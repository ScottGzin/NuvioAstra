//! Subtitle sync by ear (contributed by aelrased, pull request #6): for the subtitle menu's
//! "Sincronizar pelo áudio" button only, never on its own.
//!
//! Stretches of the film's sound from where the user is watching are decoded, two at a time, by
//! silent mpv cores (`ao=pcm`, 16 kHz mono, far faster than real time). The WebRTC voice detector
//! marks speech in each, and `nuvio_core::autosync_audio::Listener` adds them up until the place of
//! the subtitle file is clear: the shift and, for a file made for another frame rate, the speed.
//! Real films (speech under music, dubs whose timing drifts a little) need a few stretches: it
//! stops as soon as the answer is clear, usually after 3 to 5.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use nuvio_core::autosync::SyncCue;
use nuvio_core::autosync_audio::{spoken_lines, AudioMatch, Heard, Listener};
#[cfg(test)]
use nuvio_core::autosync_audio::listen_at;
use nuvio_core::voice_activity::detect_speech;
use nuvio_player::mpv::{Mpv, MpvApi, MpvEventEndFile, MpvEventLogMessage, EVENT_END_FILE, EVENT_FILE_LOADED, EVENT_LOG_MESSAGE, EVENT_PLAYBACK_RESTART, EVENT_SHUTDOWN};

/// Length of one stretch (seconds), the most stretches heard, and how many are read at once.
const STRETCH_SECONDS: f64 = 30.0;
const MOST_STRETCHES: usize = 10;
const AT_ONCE: usize = 2;
/// One stretch that has not finished by then is left out.
const STRETCH_LIMIT: Duration = Duration::from_secs(30);
/// The whole search, whatever happens.
const TOTAL_LIMIT: Duration = Duration::from_secs(90);

pub enum Outcome {
    Found(AudioMatch),
    /// Not enough speech heard, or nothing clear: nothing changes.
    NoMatch,
    Cancelled,
    /// No mpv library, or the video's sound could not be read at all.
    Unavailable,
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

/// Decodes one stretch and marks its speech. `progress` gets 0..1 of the stretch as it is read.
fn hear(
    api: &Arc<MpvApi>,
    url: &str,
    headers: &[(String, String)],
    at: f64,
    length: f64,
    stop: &dyn Fn() -> bool,
    progress: &dyn Fn(f64),
) -> Option<Heard> {
    let pcm = decode(api, url, headers, at, length, STRETCH_LIMIT, stop, progress)?;
    Some(Heard { start: at, speech: detect_speech(&pcm) })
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

/// Where to listen: stretches one after another from just after `now` (what the user is about to
/// see), or before it when the film is nearly over.
fn stretches(duration: f64, now: f64) -> Vec<f64> {
    let first = (now + 3.0).max(0.0);
    let mut spots: Vec<f64> = (0..MOST_STRETCHES)
        .map(|k| first + k as f64 * STRETCH_SECONDS)
        .filter(|at| at + STRETCH_SECONDS <= duration - 2.0)
        .collect();
    let mut back = first - STRETCH_SECONDS;
    while spots.len() < MOST_STRETCHES && back >= 0.0 {
        spots.push(back);
        back -= STRETCH_SECONDS;
    }
    spots
}

/// Listens to the film and finds where `target` belongs. `progress` gets 0..1 now and then;
/// `cancel` stops everything (the decoders included).
pub fn sync_by_ear(
    url: &str,
    headers: &[(String, String)],
    target: &[SyncCue],
    duration: f64,
    now: f64,
    cancel: &AtomicBool,
    progress: &(dyn Fn(f64) + Sync),
) -> Outcome {
    let lines = spoken_lines(target);
    if lines.len() < 4 || duration <= 90.0 {
        return Outcome::NoMatch;
    }
    let Some(api) = nuvio_player::locate_libmpv().and_then(|lib| MpvApi::load(&lib).ok()) else {
        return Outcome::Unavailable;
    };
    let spots = stretches(duration, now);
    if spots.is_empty() {
        return Outcome::NoMatch;
    }
    let done = AtomicBool::new(false);
    let stop = || done.load(Ordering::Relaxed) || cancel.load(Ordering::Relaxed);
    // The bar: each stretch is a share of the most that may be needed; it jumps to the end when the
    // answer comes early.
    let shares = Mutex::new(vec![0.0f64; spots.len()]);
    let report = |index: usize, share: f64| {
        let total = {
            let mut shares = shares.lock().expect("ear progress");
            shares[index] = shares[index].max(share);
            shares.iter().sum::<f64>() / shares.len() as f64
        };
        progress(total * 0.95);
    };
    let next = std::sync::atomic::AtomicUsize::new(0);
    let started = Instant::now();
    let (sender, receiver) = mpsc::channel::<Option<Heard>>();
    let (found, read) = std::thread::scope(|scope| {
        for _ in 0..AT_ONCE.min(spots.len()) {
            let sender = sender.clone();
            let (api, stop, report, next, spots) = (&api, &stop, &report, &next, &spots);
            scope.spawn(move || loop {
                if stop() {
                    break;
                }
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some(at) = spots.get(index).copied() else { break };
                let heard = hear(api, url, headers, at, STRETCH_SECONDS, stop, &|share| report(index, share));
                if sender.send(heard).is_err() {
                    break;
                }
            });
        }
        drop(sender);
        let mut listener = Listener::new(lines.clone());
        let mut read = 0usize;
        let mut found = None;
        loop {
            let left = TOTAL_LIMIT.saturating_sub(started.elapsed());
            match receiver.recv_timeout(left.min(Duration::from_millis(200))) {
                Ok(spot) => {
                    if let Some(spot) = spot {
                        read += 1;
                        if let Some(m) = listener.add(spot) {
                            found = Some(m);
                            break;
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if cancel.load(Ordering::Relaxed) || left.is_zero() {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        // The rest stop now (the scope waits for their mpv cores to close).
        done.store(true, Ordering::Relaxed);
        eprintln!("[autosync] by ear: {read} stretches read from {now:.0} s; {}", listener.detail);
        (found, read)
    });
    if cancel.load(Ordering::Relaxed) {
        return Outcome::Cancelled;
    }
    progress(1.0);
    match found {
        Some(m) => Outcome::Found(m),
        None if read == 0 => Outcome::Unavailable,
        None => Outcome::NoMatch,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILM: &str = "http://127.0.0.1:39601/film.wav";
    const DURATION: f64 = 720.0;

    fn cues(name: &str) -> Vec<SyncCue> {
        let dir = std::env::var("NUVIO_EAR_DIR").expect("NUVIO_EAR_DIR");
        let path = std::path::Path::new(&dir).join(name);
        nuvio_core::autosync::parse_cues(&std::fs::read_to_string(&path).unwrap(), &path.to_string_lossy())
    }

    fn run(name: &str, cancel_after: Option<Duration>) -> (Outcome, Duration, usize) {
        run_at(FILM, name, cancel_after)
    }

    fn run_at(film: &str, name: &str, cancel_after: Option<Duration>) -> (Outcome, Duration, usize) {
        run_film(film, DURATION, name, cancel_after)
    }

    fn run_film(film: &str, duration: f64, name: &str, cancel_after: Option<Duration>) -> (Outcome, Duration, usize) {
        let target = cues(name);
        let cancel = AtomicBool::new(false);
        let reports = std::sync::atomic::AtomicUsize::new(0);
        let started = Instant::now();
        let outcome = std::thread::scope(|scope| {
            if let Some(after) = cancel_after {
                let cancel = &cancel;
                scope.spawn(move || {
                    std::thread::sleep(after);
                    cancel.store(true, Ordering::Relaxed);
                });
            }
            sync_by_ear(film, &[], &target, duration, 30.0, &cancel, &|_| {
                reports.fetch_add(1, Ordering::Relaxed);
            })
        });
        (outcome, started.elapsed(), reports.load(Ordering::Relaxed))
    }

    #[test]
    #[ignore]
    fn finds_a_plain_delay() {
        let (outcome, took, reports) = run("shift.srt", None);
        let Outcome::Found(m) = outcome else { panic!("no match") };
        eprintln!("shift: {:.3} s, scale {:.5}, score {:.3}, {took:?}, {reports} progress reports", m.shift, m.scale, m.score);
        assert_eq!(m.scale, 1.0);
        assert!((m.shift - 2.4).abs() < 0.15, "shift {}", m.shift);
        assert!(took < Duration::from_secs(20), "took {took:?}");
        assert!(reports > 3);
    }

    #[test]
    #[ignore]
    fn finds_another_frame_rate() {
        let (outcome, took, _) = run("rate.srt", None);
        let Outcome::Found(m) = outcome else { panic!("no match") };
        eprintln!("rate: {:.3} s, scale {:.5}, score {:.3}, {took:?}", m.shift, m.scale, m.score);
        assert!((m.scale - 25.0 / 23.976).abs() < 1e-6, "scale {}", m.scale);
        assert!((m.shift + 1.5).abs() < 0.15, "shift {}", m.shift);
    }

    /// A real episode on disk (`NUVIO_EAR_FILE`, `NUVIO_EAR_REAL_SRT`), started from two places where
    /// its true delay was measured over two-minute windows (`NUVIO_EAR_EXPECT` = "900:-2.2,1500:-3.0").
    #[test]
    #[ignore]
    fn real_episode() {
        let file = std::env::var("NUVIO_EAR_FILE").unwrap();
        let srt = std::env::var("NUVIO_EAR_REAL_SRT").unwrap();
        let target = nuvio_core::autosync::parse_cues(&std::fs::read_to_string(&srt).unwrap(), &srt);
        for case in std::env::var("NUVIO_EAR_EXPECT").unwrap().split(',') {
            let (now, expect) = case.split_once(':').unwrap();
            let (now, expect): (f64, f64) = (now.parse().unwrap(), expect.parse().unwrap());
            let t = Instant::now();
            let outcome = sync_by_ear(&file, &[], &target, 2524.0, now, &AtomicBool::new(false), &|_| {});
            let Outcome::Found(m) = outcome else { panic!("no match from {now} s ({:?})", t.elapsed()) };
            eprintln!("real from {now} s: {:.2} s (expected {expect}), scale {:.5}, score {:.3}, {} stretches, {:?}", m.shift, m.scale, m.score, m.agree, t.elapsed());
            assert_eq!(m.scale, 1.0);
            assert!((m.shift - expect).abs() <= 0.6, "shift {} expected {expect}", m.shift);
        }
    }

    /// Speech over music and effects, with the subtitle of another release.
    #[test]
    #[ignore]
    fn film_like_sound_and_subtitle() {
        let (outcome, took, _) = run_film("http://127.0.0.1:39601/film2.wav", 900.0, "real.srt", None);
        let Outcome::Found(m) = outcome else { panic!("no match ({took:?})") };
        eprintln!("film2: {:.3} s, scale {:.5}, score {:.3}, {took:?}", m.shift, m.scale, m.score);
        assert_eq!(m.scale, 1.0);
        assert!((m.shift - 3.1).abs() <= 0.5, "shift {}", m.shift);
    }

    #[test]
    #[ignore]
    fn film_like_sound_and_another_frame_rate() {
        let (outcome, took, _) = run_film("http://127.0.0.1:39601/film2.wav", 900.0, "real_rate.srt", None);
        let Outcome::Found(m) = outcome else { panic!("no match ({took:?})") };
        eprintln!("film2 rate: {:.3} s, scale {:.5}, score {:.3}, {took:?}", m.shift, m.scale, m.score);
        assert!((m.scale - 25.0 / 23.976).abs() < 1e-6, "scale {}", m.scale);
        assert!((m.shift + 0.8).abs() <= 0.5, "shift {}", m.shift);
    }

    /// Saves the sound of a few stretches of a real stream once (`NUVIO_EAR_URL`, the subtitle in
    /// `NUVIO_EAR_DIR/real-film.srt`), so the sync can be studied offline without asking the host
    /// again: `stretch-<seconds>.pcm` in `NUVIO_EAR_DIR`.
    #[test]
    #[ignore]
    fn dump_real_stretches() {
        let url = std::env::var("NUVIO_EAR_URL").expect("NUVIO_EAR_URL");
        let duration: f64 = std::env::var("NUVIO_EAR_DURATION").expect("NUVIO_EAR_DURATION").parse().unwrap();
        let dir = std::path::PathBuf::from(std::env::var("NUVIO_EAR_DIR").unwrap());
        let lines = spoken_lines(&cues("real-film.srt"));
        let count: usize = std::env::var("NUVIO_EAR_COUNT").ok().and_then(|c| c.parse().ok()).unwrap_or(6);
        let spots = listen_at(&lines, duration, 600.0, count, 30.0);
        let api = MpvApi::load(&nuvio_player::locate_libmpv().unwrap()).unwrap();
        let started = Instant::now();
        std::thread::scope(|scope| {
            for at in spots.iter().copied() {
                let (api, dir, url) = (&api, &dir, &url);
                scope.spawn(move || {
                    let t = Instant::now();
                    let pcm = decode(api, url, &[], at, 30.0, STRETCH_LIMIT, &|| false, &|_| {});
                    match pcm {
                        Some(pcm) => {
                            let bytes: Vec<u8> = pcm.iter().flat_map(|x| x.to_le_bytes()).collect();
                            std::fs::write(dir.join(format!("stretch-{at:.1}.pcm")), bytes).unwrap();
                            eprintln!("stretch {at:.1}: {} s in {:?}", pcm.len() / 16_000, t.elapsed());
                        }
                        None => eprintln!("stretch {at:.1}: failed after {:?}", t.elapsed()),
                    }
                });
            }
        });
        eprintln!("all in {:?}", started.elapsed());
    }

    /// The whole sound of a local file (`NUVIO_EAR_FILE`) to `NUVIO_EAR_DIR/whole.pcm`.
    #[test]
    #[ignore]
    fn dump_whole_file() {
        let file = std::env::var("NUVIO_EAR_FILE").unwrap();
        let dir = std::path::PathBuf::from(std::env::var("NUVIO_EAR_DIR").unwrap());
        let api = MpvApi::load(&nuvio_player::locate_libmpv().unwrap()).unwrap();
        let t = Instant::now();
        let pcm = decode(&api, &file, &[], 0.0, 1.0e6, Duration::from_secs(600), &|| false, &|_| {}).expect("decoded");
        let bytes: Vec<u8> = pcm.iter().flat_map(|x| x.to_le_bytes()).collect();
        std::fs::write(dir.join("whole.pcm"), bytes).unwrap();
        eprintln!("whole: {} s of sound in {:?}", pcm.len() / 16_000, t.elapsed());
    }

    /// The voice detector's flags for `NUVIO_EAR_DIR/whole.pcm` (one byte per 10 ms) to `whole.vad`.
    #[test]
    #[ignore]
    fn dump_whole_speech_flags() {
        let dir = std::path::PathBuf::from(std::env::var("NUVIO_EAR_DIR").unwrap());
        let bytes = std::fs::read(dir.join("whole.pcm")).unwrap();
        let pcm: Vec<i16> = bytes.chunks_exact(2).map(|p| i16::from_le_bytes([p[0], p[1]])).collect();
        std::fs::write(dir.join("whole.vad"), detect_speech(&pcm)).unwrap();
    }

    #[test]
    #[ignore]
    fn leaves_a_subtitle_that_does_not_belong() {
        let (outcome, took, _) = run("other.srt", None);
        if let Outcome::Found(m) = &outcome { eprintln!("other FOUND: {:.2} s scale {:.5} score {:.3} elsewhere {:.3} n {}", m.shift, m.scale, m.score, m.elsewhere, m.agree); }
        eprintln!("other: {took:?}");
        assert!(matches!(outcome, Outcome::NoMatch));
    }

    #[test]
    #[ignore]
    fn stops_when_cancelled() {
        // A slow host (128 KiB/s): the decoders are still reading when the user cancels.
        let (outcome, took, _) = run_at("http://127.0.0.1:39601/slow/film.wav", "shift.srt", Some(Duration::from_millis(1500)));
        eprintln!("cancel: {took:?}");
        assert!(matches!(outcome, Outcome::Cancelled));
        assert!(took < Duration::from_secs(3), "took {took:?}");
        let left: Vec<_> = std::fs::read_dir(std::env::temp_dir())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(&format!("nuvio-ear-{}-", std::process::id())))
            .collect();
        assert!(left.is_empty(), "temporary files left: {}", left.len());
    }

    /// mpv shows a line at film time = file time x `sub-speed` + `sub-delay`, as applied.
    #[test]
    #[ignore]
    fn mpv_applies_speed_and_delay_as_found() {
        let lib = nuvio_player::locate_libmpv().expect("libmpv");
        let api = MpvApi::load(&lib).unwrap();
        let core = Mpv::create(api).unwrap();
        for (k, v) in [("config", "no"), ("terminal", "no"), ("vo", "null"), ("ao", "null"), ("pause", "yes"), ("force-window", "no")] {
            core.set_option(k, v).unwrap();
        }
        core.initialize().unwrap();
        core.command(&["loadfile", FILM]).unwrap();
        let wait = |cond: &dyn Fn() -> bool| {
            let t = Instant::now();
            while !cond() && t.elapsed() < Duration::from_secs(10) {
                // SAFETY: only this thread waits on this handle.
                unsafe { core.wait_event(0.05) };
            }
        };
        wait(&|| core.get_f64("duration").is_some());
        let dir = std::env::var("NUVIO_EAR_DIR").unwrap();
        let srt = std::path::Path::new(&dir).join("rate.srt");
        core.command(&["sub-add", &srt.to_string_lossy(), "select"]).unwrap();
        let scale = 25.0 / 23.976;
        core.set_property_f64("sub-speed", scale).unwrap();
        core.set_property_f64("sub-delay", -1.5).unwrap();
        // A late line, where a delay alone would be ~25 s off.
        let late = cues("rate.srt").into_iter().rev().nth(3).unwrap();
        let film = late.start_ms as f64 / 1000.0 * scale - 1.5 + 0.3;
        core.command(&["seek", &format!("{film:.3}"), "absolute+exact"]).unwrap();
        wait(&|| core.get_string("sub-text").is_some_and(|t| !t.is_empty()));
        assert_eq!(core.get_string("sub-text").as_deref(), Some(late.text.as_str()));
    }
}
