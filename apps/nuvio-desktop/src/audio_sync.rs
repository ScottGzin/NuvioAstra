//! Subtitle sync by ear: the audio sync of NuvioTV Reshaped (https://github.com/DavidVamaiotu/NuvioTV-Reshaped,
//! GPL-3.0) brought to Nuvio Astra, started only by the subtitle menu's button. The first version
//! of sync by ear was contributed by aelrased (pull request #6).
//!
//! As Reshaped does with mpv, the film is heard through stretches decoded by silent mpv cores
//! (`ao=pcm`, 16 kHz mono, far faster than real time): four 30 s spots spread over the film where
//! the subtitles say people talk (`planner`), plus the three minutes ahead of where the user is.
//! Silero VAD turns them into a speech timeline and the `tracker` decides when the evidence is
//! enough. After that, the session keeps listening ahead of playback (one minute in three) to
//! refine the timing and catch a jump (a release that cuts or adds a scene): each part of the
//! film then gets its own delay, applied as playback reaches it. Meanwhile other subtitles in the
//! same language are tested (`pool`), and, when the speech model is installed, English words are
//! recognised and matched to English subtitles (`asr`), which pins the subtitle much faster.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use nuvio_core::audiosync::analyzer::{Segmenter, StretchAnalyzer};
use nuvio_core::audiosync::asr::engine::{AsrLock, Engine, Reference};
use nuvio_core::audiosync::pool::Pool;
use nuvio_core::audiosync::timeline::{frame_for_time_us, SpeechTimeline};
use nuvio_core::audiosync::track::SpeechTrack;
use nuvio_core::audiosync::tracker::{Outcome as Track, SyncModel, Tracker};
use nuvio_core::audiosync::{cues_of, planner};
use nuvio_core::autosync::SyncCue;
use nuvio_player::mpv::{Mpv, MpvApi, MpvEventEndFile, MpvEventLogMessage, EVENT_END_FILE, EVENT_FILE_LOADED, EVENT_LOG_MESSAGE, EVENT_PLAYBACK_RESTART, EVENT_SHUTDOWN};


/// Length of one stretch (seconds).
const STRETCH_SECONDS: f64 = 30.0;
/// Spots sampled across the film (Reshaped's high setting).
const SPOT_COUNT: usize = 4;
/// Stretches decoded at once: each is its own connection to the host.
const AT_ONCE: usize = 3;
/// How far ahead of the playhead the audio is kept known while searching (Reshaped's local window).
const AHEAD_SECONDS: f64 = 180.0;
/// One stretch that has not finished by then is left out.
const STRETCH_LIMIT: Duration = Duration::from_secs(45);
const TICK: Duration = Duration::from_millis(250);
/// After a confirmed lock everything ahead is still heard this long, then a minute in three.
const FULL_ANALYSIS_AFTER_LOCK: Duration = Duration::from_secs(10 * 60);
const SEARCH_INTERVAL: Duration = Duration::from_secs(3);
const ALIGN_INTERVAL: Duration = Duration::from_secs(8);
/// The button waits this long for a first answer at most; listening then goes on quietly.
const FIRST_ANSWER_LIMIT: Duration = Duration::from_secs(150);
/// After the first round, how long the button waits for an early estimate from playback audio.
const WAIT_AFTER_ROUND: Duration = Duration::from_secs(45);
/// Alternatives and English references downloaded at most (as Reshaped).
const MAX_ALTERNATIVES: usize = 12;
const MAX_REFERENCES: usize = 4;
/// Speech is recognised ahead of references still downloading for this long.
const REFERENCE_WAIT_MS: u64 = 30_000;
/// Remembered syncs (stream and subtitle), most recent first.
const MAX_REMEMBERED: usize = 200;

/// The first answer, for the subtitle menu.
#[derive(Debug, Clone)]
pub enum Outcome {
    /// Applied: the delay at the playhead, the speed, and whether it is still an early estimate.
    Found { delay_ms: i64, speed: f64, estimated: bool, parts: usize, method: &'static str },
    /// Nothing clear yet; listening goes on quietly and a later match is announced.
    NoMatch,
    Cancelled,
    /// No mpv library, or the video's sound could not be read at all.
    Unavailable,
}

/// A later change, announced to the menu.
#[derive(Debug, Clone)]
pub enum Change {
    Synced { delay_ms: i64, speed: f64, parts: usize },
    Adjusted { delay_ms: i64, parts: usize },
    Withdrawn,
    Switched { title: String },
}

/// What the session needs from the player and the app.
pub trait Host: Send + Sync {
    /// Playback position (seconds); None when that playback has ended.
    fn playhead(&self) -> Option<f64>;
    /// The subtitle being synced is still the one shown.
    fn still_shown(&self) -> bool;
    /// Applies `film = file x speed + delay`; returns what was applied.
    fn apply(&self, speed: f64, delay_ms: i64) -> Option<(f64, i64)>;
    /// The subtitle delay the player has now (to keep the user's own nudges on top).
    fn current_delay(&self) -> Option<i64>;
    /// Language of the playing audio, when tagged.
    fn audio_language(&self) -> Option<String>;
    /// Other subtitles in the language of the one synced: (key, cues), downloaded on demand.
    fn alternatives(&self, limit: usize) -> Vec<(String, Vec<SyncCue>)>;
    /// English subtitles of this title: (key, cues).
    fn english_references(&self, limit: usize) -> Vec<(String, Vec<SyncCue>)>;
    /// Shows the alternative `key` instead (it fits the audio); its title when it worked.
    fn switch_to(&self, key: &str) -> Option<String>;
    fn progress(&self, value: f64);
    fn changed(&self, change: Change);
}

pub struct Request {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub duration: f64,
    pub target: Vec<SyncCue>,
    /// Language of the subtitle synced (an English one is its own recognition reference).
    pub target_language: Option<String>,
    /// Identity of the stream for remembered syncs.
    pub stream_key: String,
    /// The speech model is installed: words are recognised too (it loads in the background).
    pub speech: bool,
}

/// The decoded sound of one stretch, removed whatever happens.
struct TempFile(PathBuf);

impl TempFile {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!("nuvio-ear-{}-{n}.pcm", std::process::id())))
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The sound of one stretch: 16 kHz mono 16-bit samples.
fn decode(
    api: &Arc<MpvApi>,
    url: &str,
    headers: &[(String, String)],
    at: f64,
    length: f64,
    limit: Duration,
    stop: &dyn Fn() -> bool,
    progress: &dyn Fn(f64),
) -> Option<Vec<i16>> {
    let file = TempFile::new();
    let fail = |step: &str, error: String| eprintln!("[autosync] by ear at {at:.0} s: {step}: {error}");
    let core = Mpv::create(api.clone()).map_err(|e| fail("create", e.to_string())).ok()?;
    let path = file.0.to_string_lossy().into_owned();
    let start = format!("{at:.3}");
    let end = format!("{:.3}", at + length);
    for (name, value) in [
        ("config", "no"),
        ("terminal", "no"),
        ("load-scripts", "no"),
        ("ytdl", "no"),
        ("input-default-bindings", "no"),
        ("audio-display", "no"),
        ("sub-auto", "no"),
        ("audio-file-auto", "no"),
        ("network-timeout", "15"),
        ("ao", "pcm"),
        ("ao-pcm-file", path.as_str()),
        ("ao-pcm-waveheader", "no"),
        ("audio-format", "s16"),
        ("audio-samplerate", "16000"),
        ("audio-channels", "mono"),
        ("hr-seek", "yes"),
        ("vid", "no"),
        ("sid", "no"),
        ("mute", "no"),
        ("volume", "100"),
        ("start", start.as_str()),
        ("end", end.as_str()),
    ] {
        core.set_option(name, value).map_err(|e| fail(name, e.to_string())).ok()?;
    }
    let fields: Vec<String> = headers
        .iter()
        .filter(|(name, value)| !name.is_empty() && !value.is_empty())
        .map(|(name, value)| format!("{name}: {value}"))
        .collect();
    if !fields.is_empty() {
        core.set_option_string_list("http-header-fields", &fields).ok()?;
    }
    core.initialize().map_err(|e| fail("initialize", e.to_string())).ok()?;
    let _ = core.request_log_messages("error");
    core.command(&["loadfile", url]).map_err(|e| fail("loadfile", e.to_string())).ok()?;
    let started = Instant::now();
    let mut finished = false;
    // The bar moves while the file opens and seeks too (a slow host can take a few seconds there):
    // opening is the first 25 % of this stretch, the sound read the rest.
    let mut stage = 0.0f64;
    while started.elapsed() < limit {
        if stop() {
            return None;
        }
        // SAFETY: only this thread waits on this handle, and the event (and what it points to) is
        // read before the next wait.
        let raw = unsafe { &*core.wait_event(0.1) };
        let event = raw.event_id;
        if event == EVENT_LOG_MESSAGE && !raw.data.is_null() {
            // SAFETY: a log event carries a `mpv_event_log_message` with C strings.
            let text = unsafe { std::ffi::CStr::from_ptr((*(raw.data as *const MpvEventLogMessage)).text) };
            fail("mpv", text.to_string_lossy().trim().to_string());
        }
        if event == EVENT_END_FILE || event == EVENT_SHUTDOWN {
            if event == EVENT_END_FILE && !raw.data.is_null() {
                // SAFETY: an end-file event carries a `mpv_event_end_file`.
                let end = unsafe { &*(raw.data as *const MpvEventEndFile) };
                if end.reason == 4 {
                    fail("open", format!("mpv error {}", end.error));
                    return None;
                }
            }
            finished = true;
            break;
        }
        if event == EVENT_FILE_LOADED {
            stage = stage.max(0.12);
        } else if event == EVENT_PLAYBACK_RESTART {
            stage = stage.max(0.25);
        }
        let waiting = 0.12 * (1.0 - (-started.elapsed().as_secs_f64() / 4.0).exp());
        let read = if stage >= 0.25 { core.get_f64("time-pos").map_or(0.0, |pos| ((pos - at) / length).clamp(0.0, 1.0)) } else { 0.0 };
        progress(if stage >= 0.25 { 0.25 + 0.75 * read } else { stage.max(waiting) });
    }
    let _ = core.command(&["stop"]);
    drop(core);
    if !finished {
        if !stop() {
            fail("decode", "too slow".into());
        }
        return None;
    }
    progress(1.0);
    let bytes = std::fs::read(&file.0).ok()?;
    if bytes.len() < 16_000 * 2 * 10 {
        fail("decode", format!("only {} bytes of sound", bytes.len()));
        return None; // under 10 s of sound
    }
    Some(bytes.chunks_exact(2).map(|pair| i16::from_le_bytes([pair[0], pair[1]])).collect())
}


// ---------------------------------------------------------------- remembered syncs

fn remembered() -> &'static Mutex<VecDeque<(String, SyncModel)>> {
    static R: OnceLock<Mutex<VecDeque<(String, SyncModel)>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn remember_key(stream: &str, cues: &[SyncCue]) -> String {
    let mut hash = cues.len() as i64;
    for cue in cues {
        hash = hash.wrapping_mul(31).wrapping_add(cue.start_ms / 100);
    }
    format!("{stream}|{hash}")
}

fn recall(key: &str) -> Option<SyncModel> {
    let mut list = remembered().lock().expect("remembered");
    let at = list.iter().position(|(k, _)| k == key)?;
    let entry = list.remove(at)?;
    list.push_front(entry.clone());
    Some(entry.1)
}

fn remember(key: &str, model: &SyncModel) {
    let mut list = remembered().lock().expect("remembered");
    list.retain(|(k, _)| k != key);
    list.push_front((key.to_string(), model.clone()));
    list.truncate(MAX_REMEMBERED);
}

// ---------------------------------------------------------------- the session

#[derive(Debug, Clone, Copy)]
struct Job {
    at: f64,
    spread: bool,
    /// Part of the first round (the button's progress bar).
    initial: bool,
}

struct Shared {
    timeline: Mutex<SpeechTimeline>,
    jobs: Mutex<VecDeque<Job>>,
    /// Stretch starts queued, being read, or read (deciseconds), so none is read twice.
    taken: Mutex<HashSet<i64>>,
    asr: Option<Mutex<Engine>>,
    stop: AtomicBool,
    initial_total: AtomicUsize,
    initial_done: AtomicUsize,
    initial_heard: AtomicUsize,
    /// Share of the stretches being read now (for the bar).
    reading: Mutex<HashMap<i64, f64>>,
}

impl Shared {
    fn queue(&self, job: Job) -> bool {
        let key = (job.at * 10.0).round() as i64;
        if !self.taken.lock().expect("taken").insert(key) {
            return false;
        }
        if job.initial {
            self.initial_total.fetch_add(1, Ordering::Relaxed);
        }
        let mut jobs = self.jobs.lock().expect("jobs");
        if job.spread { jobs.push_front(job) } else { jobs.push_back(job) }
        true
    }
}

/// Runs one sync until it is cancelled, the subtitle changes or playback ends. `first` gets the
/// first answer for the button.
pub fn run(host: Arc<dyn Host>, request: Request, cancel: Arc<AtomicBool>, first: mpsc::Sender<Outcome>) {
    let Some(api) = nuvio_player::locate_libmpv().and_then(|lib| MpvApi::load(&lib).ok()) else {
        let _ = first.send(Outcome::Unavailable);
        return;
    };
    let mut target_cues = request.target.clone();
    let mut track = Arc::new(SpeechTrack::from_cues(&cues_of(&target_cues)));
    if track.len() < 20 || request.duration < 120.0 {
        let _ = first.send(Outcome::NoMatch);
        return;
    }
    let english = request.target_language.as_deref().is_some_and(|l| crate::services::playback::language_matches(Some(l), "en"));
    let foreign_audio = host.audio_language().is_some_and(|l| !l.is_empty() && !matches!(l.as_str(), "und" | "mul" | "zxx" | "unknown") && !crate::services::playback::language_matches(Some(&l), "en"));
    let speech = request.speech && !foreign_audio;
    let shared = Arc::new(Shared {
        timeline: Mutex::new(SpeechTimeline::new()),
        jobs: Mutex::default(),
        taken: Mutex::default(),
        asr: speech.then(|| Mutex::new(Engine::new())),
        stop: AtomicBool::new(false),
        initial_total: AtomicUsize::new(0),
        initial_done: AtomicUsize::new(0),
        initial_heard: AtomicUsize::new(0),
        reading: Mutex::default(),
    });
    let duration_ms = (request.duration * 1_000.0) as i64;
    let mut tracker = Tracker::new(track.clone());
    let mut pool = Pool::new(track.clone());
    pool.media_duration_ms = duration_ms;
    let mut remember_as = remember_key(&request.stream_key, &target_cues);
    let mut sent_first = false;
    let started = Instant::now();
    let mut model: Option<SyncModel> = None;
    let mut estimated = false;
    let mut method: &'static str = "speech detection";

    // A sync found the last time this subtitle played on this stream.
    if let Some(known) = recall(&remember_as) {
        tracker.adopt(known.clone());
        model = Some(known);
        method = "remembered";
    }

    // Spots across the film, then the three minutes ahead of the user.
    let now = host.playhead().unwrap_or(0.0);
    let now_ms = (now * 1_000.0) as i64;
    let not_before = if now < 600.0 { now_ms + (AHEAD_SECONDS * 1_000.0) as i64 + 30_000 } else { 0 };
    let ahead_end = (now + AHEAD_SECONDS).min(request.duration - 2.0);
    for spot in planner::plan(&[&track], duration_ms, SPOT_COUNT, 30_000, not_before) {
        let at = spot as f64 / 1_000.0;
        if at >= now - 30.0 && at <= ahead_end {
            continue;
        }
        shared.queue(Job { at, spread: true, initial: true });
    }
    let mut at = (now + 1.0).max(0.0);
    while at + 10.0 < ahead_end {
        shared.queue(Job { at, spread: false, initial: true });
        at += STRETCH_SECONDS;
    }
    if shared.initial_total.load(Ordering::Relaxed) == 0 {
        let _ = first.send(Outcome::NoMatch);
        return;
    }

    // Recognition: the target itself when it is English, else English references bridged to it.
    if let Some(asr) = &shared.asr {
        let mut engine = asr.lock().expect("asr");
        let own = english.then(|| Arc::new(Reference::new("target", &cues_of(&target_cues), None)));
        engine.start_session(track.clone(), own.into_iter().collect());
        engine.expect_references(REFERENCE_WAIT_MS);
        engine.on_playhead(now_ms);
    }

    let (lock_tx, lock_rx) = mpsc::channel::<AsrLock>();
    let (alt_tx, alt_rx) = mpsc::channel::<(bool, String, Vec<SyncCue>)>();

    let stopped = || shared.stop.load(Ordering::Relaxed) || cancel.load(Ordering::Relaxed);
    std::thread::scope(|scope| {
        // Decoders.
        for worker in 0..AT_ONCE {
            let (shared, api, url, headers, stopped) = (&shared, &api, &request.url, &request.headers, &stopped);
            scope.spawn(move || {
                // Start one connection first; the others join once it has read something.
                if worker > 0 {
                    while !stopped() && shared.initial_done.load(Ordering::Relaxed) == 0 && shared.jobs.lock().expect("jobs").len() > 0 {
                        std::thread::sleep(Duration::from_millis(200));
                    }
                }
                while !stopped() {
                    let job = shared.jobs.lock().expect("jobs").pop_front();
                    let Some(job) = job else {
                        std::thread::sleep(Duration::from_millis(250));
                        continue;
                    };
                    let key = (job.at * 10.0).round() as i64;
                    let report = |share: f64| {
                        shared.reading.lock().expect("reading").insert(key, share);
                    };
                    let pcm = decode(api, url, headers, job.at, STRETCH_SECONDS, STRETCH_LIMIT, stopped, &|share| if job.initial { report(share) });
                    shared.reading.lock().expect("reading").remove(&key);
                    if let Some(pcm) = pcm {
                        let samples: Vec<f32> = pcm.iter().map(|s| *s as f32 / 32_768.0).collect();
                        let mut analyzer = StretchAnalyzer::new((job.at * 1_000_000.0) as i64);
                        if shared.asr.is_some() {
                            let target = shared.clone();
                            let spread = job.spread;
                            analyzer.segmenter = Some(Segmenter::new(Box::new(move |frame, samples| {
                                if let Some(asr) = &target.asr {
                                    asr.lock().expect("asr").offer_segment(frame, samples, spread);
                                }
                            })));
                        }
                        let mut heard = Vec::with_capacity(1_000);
                        analyzer.accept(&samples, &mut |frame, p| heard.push((frame, p)));
                        analyzer.finish();
                        let mut timeline = shared.timeline.lock().expect("timeline");
                        for (frame, p) in heard {
                            timeline.record(frame, p);
                        }
                        if job.initial {
                            shared.initial_heard.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    if job.initial {
                        shared.initial_done.fetch_add(1, Ordering::Relaxed);
                    }
                }
            });
        }
        // Recogniser.
        if shared.asr.is_some() {
            let (shared, stopped, lock_tx) = (&shared, &stopped, lock_tx.clone());
            scope.spawn(move || {
                // Loading the model takes a few seconds: listening starts meanwhile.
                let recognizer = match crate::speech::recognizer() {
                    Ok(r) => r,
                    Err(e) => {
                        eprintln!("[autosync] speech model: {e}");
                        shared.asr.as_ref().expect("asr").lock().expect("asr").set_listening(false);
                        return;
                    }
                };
                while !stopped() {
                    let next = shared.asr.as_ref().expect("asr").lock().expect("asr").next_segment();
                    let Some((segment, generation)) = next else {
                        std::thread::sleep(Duration::from_millis(200));
                        continue;
                    };
                    let words = recognizer.transcribe(&segment.samples);
                    let timeline = shared.timeline.lock().expect("timeline").clone();
                    let mut engine = shared.asr.as_ref().expect("asr").lock().expect("asr");
                    engine.add_words(&segment, generation, &words);
                    let found = engine.evaluate(&timeline);
                    for line in engine.log.drain(..) {
                        eprintln!("[autosync] words: {line}");
                    }
                    drop(engine);
                    if let Some(found) = found {
                        let _ = lock_tx.send(found);
                    }
                }
            });
        }
        // Alternatives in the same language and English references, downloaded meanwhile.
        {
            let (host, stopped, alt_tx) = (&host, &stopped, alt_tx.clone());
            let wants_references = shared.asr.is_some();
            scope.spawn(move || {
                if wants_references {
                    for (key, cues) in host.english_references(MAX_REFERENCES) {
                        if stopped() {
                            return;
                        }
                        let _ = alt_tx.send((true, key, cues));
                    }
                }
                for (key, cues) in host.alternatives(MAX_ALTERNATIVES) {
                    if stopped() {
                        return;
                    }
                    let _ = alt_tx.send((false, key, cues));
                }
            });
        }
        drop(lock_tx);
        drop(alt_tx);

        // The session itself: apply what is found as playback goes, look ahead, decide.
        let mut last_run = Instant::now() - ALIGN_INTERVAL;
        let mut applied: Option<(f64, i64)> = None;
        let mut user_extra = 0i64;
        let mut answered_runs_after_round = 0usize;
        let mut references: Vec<Arc<Reference>> = Vec::new();
        let mut reference_cues: Vec<(String, Vec<nuvio_core::audiosync::track::Cue>)> = Vec::new();
        let mut alternatives: HashMap<String, Vec<SyncCue>> = HashMap::new();
        let mut pending_first: Option<(Outcome, Instant)> = None;
        let mut locked_at: Option<Instant> = None;
        let mut round_over_at: Option<Instant> = None;
        if let Some(m) = &model {
            let (speed, delay) = timing_at(m, now_ms, 0);
            applied = host.apply(speed, delay);
            let _ = first.send(found(applied, m, false, method));
            sent_first = true;
        }
        loop {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let Some(position) = host.playhead() else { break };
            if !host.still_shown() {
                break;
            }
            let position_ms = (position * 1_000.0) as i64;
            if let Some(asr) = &shared.asr {
                asr.lock().expect("asr").on_playhead(position_ms);
            }
            // The user's own nudges stay on top of what the sync applies.
            if let (Some((_, delay)), Some(now_delay)) = (applied, host.current_delay()) {
                if now_delay != delay {
                    user_extra += now_delay - delay;
                    applied = applied.map(|(s, _)| (s, now_delay));
                }
            }
            if let Some(m) = &model {
                let (speed, delay) = timing_at(m, position_ms, user_extra);
                if applied.is_none_or(|(s, d)| (s - speed).abs() > 1e-9 || d != delay) {
                    applied = host.apply(speed, delay).or(applied);
                }
            }
            // Keep the audio ahead of the playhead known; ten minutes after a confirmed lock, a
            // minute in three is enough to follow later jumps (as Reshaped).
            if model.is_some() && !estimated {
                locked_at.get_or_insert_with(Instant::now);
            } else {
                locked_at = None;
            }
            let confirmed = locked_at.is_some_and(|t| t.elapsed() >= FULL_ANALYSIS_AFTER_LOCK);
            let mut at = (position / STRETCH_SECONDS).floor() * STRETCH_SECONDS;
            while at < (position + AHEAD_SECONDS).min(request.duration - 12.0) {
                let minute = (at / 60.0) as i64;
                let wanted = !confirmed || minute % 3 == 0;
                if wanted && at + STRETCH_SECONDS > position {
                    let from = frame_for_time_us((at * 1_000_000.0) as i64);
                    let to = frame_for_time_us(((at + STRETCH_SECONDS) * 1_000_000.0) as i64);
                    let known = shared.timeline.lock().expect("timeline").known_frames_in(from, to);
                    if (known as i64) * 2 < to - from {
                        shared.queue(Job { at, spread: false, initial: false });
                    }
                }
                at += STRETCH_SECONDS;
            }
            // Subtitles that arrived meanwhile.
            while let Ok((is_reference, key, cues)) = alt_rx.try_recv() {
                let cues = cues_of(&cues);
                if is_reference {
                    pool.add_reference(&key, &cues);
                    reference_cues.push((key.clone(), cues.clone()));
                    let reference = Arc::new(Reference::new(&key, &cues, Some(&track)));
                    if reference.usable(false) {
                        references.push(reference.clone());
                        if let Some(asr) = &shared.asr {
                            asr.lock().expect("asr").add_reference(reference);
                        }
                    }
                } else if pool.add_candidate(&key, &cues) {
                    alternatives.insert(key, cues.iter().map(|(s, e, t)| SyncCue { start_ms: *s, end_ms: *e, text: t.clone() }).collect());
                }
            }
            // Words found the subtitle's place.
            while let Ok(found) = lock_rx.try_recv() {
                if model.is_some() && !estimated && !found.final_ {
                    continue;
                }
                let next = SyncModel { segments: found.segments.clone() };
                if found.final_ {
                    tracker.adopt(next.clone());
                    remember(&remember_as, &next);
                }
                let first_time = model.is_none();
                let moved = model.as_ref() != Some(&next);
                model = Some(next.clone());
                estimated = !found.final_;
                method = "speech recognition";
                eprintln!("[autosync] by ear: words {} {next}", if found.final_ { "locked" } else { "estimate" });
                let (speed, delay) = timing_at(&next, position_ms, if first_time { 0 } else { user_extra });
                if first_time {
                    user_extra = 0;
                }
                applied = host.apply(speed, delay).or(applied);
                if !sent_first {
                    pending_first = Some((found_outcome(applied, &next, estimated, method), Instant::now()));
                } else if moved {
                    host.changed(if first_time { Change::Synced { delay_ms: applied.map_or(delay, |a| a.1), speed, parts: next.segments.len() } } else { Change::Adjusted { delay_ms: applied.map_or(delay, |a| a.1), parts: next.segments.len() } });
                }
            }
            // Speech detection, every few seconds.
            let interval = if model.is_some() && !estimated { ALIGN_INTERVAL } else { SEARCH_INTERVAL };
            if last_run.elapsed() >= interval {
                last_run = Instant::now();
                let timeline = shared.timeline.lock().expect("timeline").clone();
                let outcome = tracker.update(&timeline, position_ms);
                if model.is_none() {
                    if let Some(e) = tracker.last_estimate {
                        eprintln!("[autosync] by ear: searching ({:.0} s heard): best {:.0} ms x{:.5} peak {:.3} separation {:.3} cues {}; {}", e.analysed_seconds, e.shift_ms, e.scale, e.peak, e.separation, e.cue_count, tracker.waiting_reason);
                    }
                }
                let first_time = model.is_none();
                match &outcome {
                    // Audio arrives here in 30 s stretches, so an early estimate can come with more
                    // lines than the tracker keeps an unconfirmed one for (35): it would be withdrawn
                    // at the next run and the subtitle would jump back. Such an estimate is skipped.
                    Track::Provisional(_, _) if tracker.last_estimate.is_some_and(|e| e.cue_count >= 35) => {}
                    Track::Provisional(m, _) if model.is_none() || estimated => {
                        model = Some(m.clone());
                        estimated = true;
                        method = "speech detection";
                    }
                    Track::Locked(m, _) => {
                        model = Some(m.clone());
                        estimated = false;
                        method = "speech detection";
                        remember(&remember_as, m);
                    }
                    Track::Refined(m, _) | Track::Jumped(m, _) => {
                        let jumped = matches!(outcome, Track::Jumped(..));
                        model = Some(m.clone());
                        remember(&remember_as, m);
                        if jumped && sent_first {
                            let (_, delay) = timing_at(m, position_ms, user_extra);
                            host.changed(Change::Adjusted { delay_ms: delay, parts: m.segments.len() });
                        }
                    }
                    Track::Retracted(_) => {
                        if model.is_some() {
                            model = None;
                            estimated = false;
                            applied = host.apply(1.0, 0);
                            if sent_first {
                                host.changed(Change::Withdrawn);
                            }
                        }
                    }
                    _ => {}
                }
                let skipped = matches!(outcome, Track::Provisional(..)) && tracker.last_estimate.is_some_and(|e| e.cue_count >= 35);
                if let (false, Track::Locked(m, e) | Track::Provisional(m, e)) = (skipped, &outcome) {
                    eprintln!("[autosync] by ear: {} {m} peak {:.3} separation {:.3} cues {} after {:.0} s heard", if matches!(outcome, Track::Locked(..)) { "locked" } else { "estimate" }, e.peak, e.separation, e.cue_count, e.analysed_seconds);
                    let (speed, delay) = timing_at(m, position_ms, if first_time { 0 } else { user_extra });
                    if first_time {
                        user_extra = 0;
                    }
                    applied = host.apply(speed, delay).or(applied);
                    if !sent_first {
                        pending_first = Some((found_outcome(applied, m, estimated, method), Instant::now()));
                    } else if first_time || matches!(outcome, Track::Locked(..)) {
                        host.changed(Change::Synced { delay_ms: applied.map_or(delay, |a| a.1), speed, parts: m.segments.len() });
                    }
                }
                // Other subtitles, while this one is not confirmed.
                if model.is_none() || estimated {
                    let words = shared.asr.as_ref().map(|a| a.lock().expect("asr").heard_words().to_vec());
                    let winner = pool.update(&timeline, words.as_deref(), started.elapsed().as_millis() as u64);
                    for line in pool.log.drain(..) {
                        eprintln!("[autosync] candidates: {line}");
                    }
                    if let Some(winner) = winner {
                        let target_title = if winner.chosen { None } else { host.switch_to(&winner.key) };
                        if winner.chosen || target_title.is_some() {
                            if let (false, Some(cues)) = (winner.chosen, alternatives.get(&winner.key)) {
                                target_cues = cues.clone();
                                track = Arc::new(SpeechTrack::from_cues(&cues_of(&target_cues)));
                                tracker = Tracker::new(track.clone());
                                remember_as = remember_key(&request.stream_key, &target_cues);
                                if let Some(asr) = &shared.asr {
                                    // The English references are bridged to the new subtitle.
                                    references = reference_cues.iter().map(|(key, cues)| Arc::new(Reference::new(key, cues, Some(&track)))).filter(|r| r.usable(false)).collect();
                                    let mut engine = asr.lock().expect("asr");
                                    engine.start_session(track.clone(), references.clone());
                                }
                            }
                            tracker.adopt(winner.model.clone());
                            remember(&remember_as, &winner.model);
                            let first_time = model.is_none();
                            model = Some(winner.model.clone());
                            estimated = false;
                            method = if winner.chosen { winner.method } else { "another subtitle" };
                            user_extra = 0;
                            let (speed, delay) = timing_at(&winner.model, position_ms, 0);
                            applied = host.apply(speed, delay).or(applied);
                            if let Some(title) = target_title {
                                host.changed(Change::Switched { title });
                            }
                            if !sent_first {
                                pending_first = Some((found_outcome(applied, &winner.model, false, method), Instant::now()));
                            } else if first_time {
                                host.changed(Change::Synced { delay_ms: delay, speed, parts: 1 });
                            }
                        }
                    }
                }
                let round_over = shared.initial_done.load(Ordering::Relaxed) >= shared.initial_total.load(Ordering::Relaxed);
                if round_over {
                    answered_runs_after_round += 1;
                    round_over_at.get_or_insert_with(Instant::now);
                }
            }
            // The button's answer: an early estimate waits briefly for its confirmation.
            if !sent_first {
                if let Some((outcome, at)) = &pending_first {
                    if !estimated || at.elapsed() > Duration::from_secs(6) || shared.initial_done.load(Ordering::Relaxed) >= shared.initial_total.load(Ordering::Relaxed) {
                        let outcome = match (outcome, &model) {
                            (Outcome::Found { .. }, Some(m)) => found_outcome(applied, m, estimated, method),
                            _ => outcome.clone(),
                        };
                        let _ = first.send(outcome);
                        sent_first = true;
                    }
                }
            }
            if !sent_first {
                let total = shared.initial_total.load(Ordering::Relaxed);
                let done = shared.initial_done.load(Ordering::Relaxed);
                if done >= total && shared.initial_heard.load(Ordering::Relaxed) == 0 {
                    let _ = first.send(Outcome::Unavailable);
                    break;
                }
                // Nothing clear after the first round: playback goes on adding audio near the user, which
                // an early estimate needs, so the button waits a little before saying it keeps listening.
                let waited = round_over_at.is_some_and(|t| t.elapsed() >= WAIT_AFTER_ROUND);
                if (done >= total && answered_runs_after_round >= 2 && waited && pending_first.is_none()) || started.elapsed() > FIRST_ANSWER_LIMIT {
                    let _ = first.send(Outcome::NoMatch);
                    sent_first = true;
                } else {
                    let reading: f64 = shared.reading.lock().expect("reading").values().sum();
                    // The first round is most of the bar; the wait for playback audio, the rest.
                    let round = ((done as f64 + reading) / total.max(1) as f64).min(1.0);
                    let wait = round_over_at.map_or(0.0, |t| (t.elapsed().as_secs_f64() / WAIT_AFTER_ROUND.as_secs_f64()).min(1.0));
                    // Opening connections and seeking take a few seconds before any stretch is read:
                    // the bar moves meanwhile so it never looks stuck.
                    let opening = 0.2 * (1.0 - (-started.elapsed().as_secs_f64() / 6.0).exp());
                    host.progress((round * 0.8 + wait * 0.15).max(opening).min(0.95));
                }
            }
            std::thread::sleep(TICK);
        }
        shared.stop.store(true, Ordering::Relaxed);
    });
    if !sent_first {
        let _ = first.send(if cancel.load(Ordering::Relaxed) { Outcome::Cancelled } else { Outcome::NoMatch });
    }
    eprintln!("[autosync] by ear: session over after {:.0} s", started.elapsed().as_secs_f64());
}

/// Speed and delay that show `model`'s mapping at `position_ms` (mpv: film = file x speed + delay).
fn timing_at(model: &SyncModel, position_ms: i64, extra_ms: i64) -> (f64, i64) {
    let segment = model.segment_at(position_ms);
    (segment.scale, segment.shift_ms.round() as i64 + extra_ms)
}

fn found_outcome(applied: Option<(f64, i64)>, model: &SyncModel, estimated: bool, method: &'static str) -> Outcome {
    found(applied, model, estimated, method)
}

fn found(applied: Option<(f64, i64)>, model: &SyncModel, estimated: bool, method: &'static str) -> Outcome {
    let segment = model.segments[0];
    let (speed, delay_ms) = applied.unwrap_or((segment.scale, segment.shift_ms.round() as i64));
    Outcome::Found { delay_ms, speed, estimated, parts: model.segments.len(), method }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A player that plays on its own clock, for the real-audio tests.
    struct FakeHost {
        started: Instant,
        from: f64,
        speedup: f64,
        applied: Mutex<Vec<(f64, f64, i64)>>,
        changes: Mutex<Vec<String>>,
    }

    impl Host for FakeHost {
        fn playhead(&self) -> Option<f64> {
            Some(self.from + self.started.elapsed().as_secs_f64() * self.speedup)
        }
        fn still_shown(&self) -> bool {
            true
        }
        fn apply(&self, speed: f64, delay_ms: i64) -> Option<(f64, i64)> {
            let at = self.playhead().unwrap_or(0.0);
            self.applied.lock().unwrap().push((at, speed, delay_ms));
            Some((speed, delay_ms))
        }
        fn current_delay(&self) -> Option<i64> {
            self.applied.lock().unwrap().last().map(|a| a.2)
        }
        fn audio_language(&self) -> Option<String> {
            None
        }
        fn alternatives(&self, _: usize) -> Vec<(String, Vec<SyncCue>)> {
            Vec::new()
        }
        fn english_references(&self, _: usize) -> Vec<(String, Vec<SyncCue>)> {
            std::env::var("NUVIO_EAR_REFERENCE").ok().map(|p| vec![("eng".to_string(), nuvio_core::autosync::parse_cues(&std::fs::read_to_string(&p).unwrap(), &p))]).unwrap_or_default()
        }
        fn switch_to(&self, _: &str) -> Option<String> {
            None
        }
        fn progress(&self, _: f64) {}
        fn changed(&self, change: Change) {
            eprintln!("change: {change:?}");
            self.changes.lock().unwrap().push(format!("{change:?}"));
        }
    }

    fn real(from: f64, speedup: f64, speech: bool, seconds: u64) -> (Outcome, Duration, Vec<(f64, f64, i64)>) {
        let file = std::env::var("NUVIO_EAR_FILE").expect("NUVIO_EAR_FILE");
        let srt = std::env::var("NUVIO_EAR_REAL_SRT").expect("NUVIO_EAR_REAL_SRT");
        let target = nuvio_core::autosync::parse_cues(&std::fs::read_to_string(&srt).unwrap(), &srt);
        let host = Arc::new(FakeHost { started: Instant::now(), from, speedup, applied: Mutex::default(), changes: Mutex::default() });
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let request = Request {
            url: file,
            headers: Vec::new(),
            duration: std::env::var("NUVIO_EAR_DURATION").map_or(2524.0, |d| d.parse().unwrap()),
            target,
            target_language: std::env::var("NUVIO_EAR_LANG").ok(),
            stream_key: format!("test-{}", std::process::id()),
            speech,
        };
        let started = Instant::now();
        let session = {
            let (host, cancel): (Arc<dyn Host>, _) = (host.clone(), cancel.clone());
            std::thread::spawn(move || run(host, request, cancel, tx))
        };
        let outcome = rx.recv_timeout(FIRST_ANSWER_LIMIT + Duration::from_secs(30)).expect("answer");
        let took = started.elapsed();
        std::thread::sleep(Duration::from_secs(seconds));
        cancel.store(true, Ordering::Relaxed);
        session.join().unwrap();
        let applied = host.applied.lock().unwrap().clone();
        (outcome, took, applied)
    }

    /// The real episode (read only): the delay drifts from about 0 to −4 s along it.
    #[test]
    #[ignore]
    fn real_episode_by_speech_detection() {
        let from: f64 = std::env::var("NUVIO_EAR_FROM").map_or(900.0, |v| v.parse().unwrap());
        let (outcome, took, applied) = real(from, 1.0, false, 0);
        eprintln!("from {from} s: {outcome:?} in {took:?}; applied {applied:?}");
        assert!(matches!(outcome, Outcome::Found { .. }), "{outcome:?}");
    }

    /// The same with English words recognised (`NUVIO_SPEECH_DIR`, `NUVIO_EAR_REFERENCE`).
    #[test]
    #[ignore]
    fn real_episode_with_words() {
        let from: f64 = std::env::var("NUVIO_EAR_FROM").map_or(900.0, |v| v.parse().unwrap());
        let (outcome, took, applied) = real(from, 1.0, true, 0);
        eprintln!("from {from} s with words: {outcome:?} in {took:?}; applied {applied:?}");
        assert!(matches!(outcome, Outcome::Found { .. }), "{outcome:?}");
    }

    /// Plays on fast (20x) after the answer, to see the follow-up across the episode.
    #[test]
    #[ignore]
    fn real_episode_followed() {
        let speedup: f64 = std::env::var("NUVIO_EAR_SPEEDUP").map_or(20.0, |v| v.parse().unwrap());
        let (outcome, took, applied) = real(std::env::var("NUVIO_EAR_FROM").map_or(300.0, |v| v.parse().unwrap()), speedup, false, 90);
        eprintln!("followed: {outcome:?} in {took:?}");
        for a in &applied {
            eprintln!("  at {:.0} s: speed {:.5} delay {} ms", a.0, a.1, a.2);
        }
    }

    /// Words of one decoded minute of the real episode.
    #[test]
    #[ignore]
    fn words_of_the_real_episode() {
        let file = std::env::var("NUVIO_EAR_FILE").expect("NUVIO_EAR_FILE");
        let api = nuvio_player::locate_libmpv().and_then(|lib| MpvApi::load(&lib).ok()).expect("mpv");
        let pcm = decode(&api, &file, &[], 900.0, 60.0, Duration::from_secs(60), &|| false, &|_| {}).expect("sound");
        let samples: Vec<f32> = pcm.iter().map(|s| *s as f32 / 32_768.0).collect();
        let recognizer = crate::speech::recognizer().expect("recognizer");
        let t = Instant::now();
        let words = recognizer.transcribe(&samples[..16_000 * 20]);
        eprintln!("{:?} in {:?}", words.iter().map(|w| w.1.as_str()).collect::<Vec<_>>(), t.elapsed());
    }
}

#[cfg(test)]
mod diagnose {
    use super::*;
    use nuvio_core::audiosync::aligner;

    /// Correlation of each subtitle near the known delay, on decoded stretches of the real episode.
    #[test]
    #[ignore]
    fn real_episode_correlation() {
        let file = std::env::var("NUVIO_EAR_FILE").unwrap();
        let api = nuvio_player::locate_libmpv().and_then(|lib| MpvApi::load(&lib).ok()).unwrap();
        let mut timeline = SpeechTimeline::new();
        let mut speech = 0.0;
        let mut frames = 0.0;
        for at in [900.0, 930.0, 960.0, 990.0, 1020.0, 1050.0] {
            let pcm = decode(&api, &file, &[], at, 30.0, Duration::from_secs(60), &|| false, &|_| {}).unwrap();
            let samples: Vec<f32> = pcm.iter().map(|s| *s as f32 / 32_768.0).collect();
            let mut analyzer = StretchAnalyzer::new((at * 1e6) as i64);
            analyzer.accept(&samples, &mut |f, p| {
                speech += p as f64;
                frames += 1.0;
                timeline.record(f, p)
            });
        }
        eprintln!("mean speech probability {:.3}", speech / frames);
        for srt in std::env::var("NUVIO_EAR_SRTS").unwrap().split(';') {
            let cues = nuvio_core::autosync::parse_cues(&std::fs::read_to_string(srt).unwrap(), srt);
            let track = SpeechTrack::from_cues(&cues_of(&cues));
            let segments = timeline.segments(1_000_000);
            let near = aligner::estimate(&segments, &track, &[1.0], -10_000.0, 10_000.0, aligner::DETECTOR_BIAS_MS);
            let all = aligner::estimate(&segments, &track, &aligner::CANDIDATE_SCALES, -60_000.0, 60_000.0, aligner::DETECTOR_BIAS_MS);
            eprintln!("{srt}: near {:?}\n   all {:?}", near.map(|e| (e.shift_ms as i64, (e.peak * 1000.0).round() / 1000.0, e.cue_count)), all.map(|e| (e.shift_ms as i64, e.scale, (e.peak * 1000.0).round() / 1000.0)));
        }
    }
}
