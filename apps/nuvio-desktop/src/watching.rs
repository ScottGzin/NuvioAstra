//! What the player knows about the movie or episode that is playing, and its commands: subtitles
//! to choose from, the skip buttons and the next-episode moment.
//!
//! Subtitle auto sync (the original's `AutomaticSubtitleSync`): an addon subtitle is compared with
//! the subtitles embedded in the video file (read from its index with small ranged requests,
//! `nuvio_core::embedded_subs`), and the constant delay found is applied (`sub-delay`). It runs when
//! an addon subtitle is loaded and from the subtitle menu. Without an embedded subtitle there is
//! nothing to compare with and nothing changes.
//!
//! Sync by ear (`crate::audio_sync`) listens to the film's own sound instead. It runs only from its
//! button in the subtitle menu, with progress shown, and can be cancelled.

use crate::services::{self, segments, subtitles};
use crate::AppState;
use nuvio_core::skip::{self, Chapter, Moments, Segment, Threshold};
use nuvio_core::stream::StreamItem;
use nuvio_player::PlayerCommand;
use nuvio_store::library::PlaybackItem;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State};

pub struct Playing {
    session: u64,
    parent_id: String,
    movie: bool,
    video: subtitles::Video,
    target: Option<segments::Target>,
    /// The last list shown (an option's index points into it).
    found: Mutex<Vec<subtitles::Found>>,
    /// Complete answers of this session: addons and services are asked once.
    listed: tokio::sync::Mutex<Option<subtitles::SubtitleList>>,
    segments: tokio::sync::OnceCell<Vec<Vec<Segment>>>,
    /// The video's address and headers (to read its embedded subtitles for auto sync).
    video_url: String,
    video_headers: BTreeMap<String, String>,
    /// mpv track title → file of each addon subtitle loaded.
    loaded_files: Mutex<HashMap<String, PathBuf>>,
    /// Embedded subtitle timelines, read once per playback.
    embedded: tokio::sync::OnceCell<Vec<Vec<nuvio_core::autosync::SyncCue>>>,
    /// The sync by ear under way (its cancel flag).
    ear: Mutex<Option<Arc<AtomicBool>>>,
}

impl Playing {
    pub fn new(session: u64, item: &PlaybackItem, stream: &StreamItem, url: &str, headers: &[(String, String)]) -> Self {
        let (season, episode) = (item.season_number.map(i64::from), item.episode_number.map(i64::from));
        let movie = item.content_type.eq_ignore_ascii_case("movie") || (season.is_none() && episode.is_none() && item.video_id == item.parent_meta_id);
        let hints = &stream.behavior_hints;
        Self {
            session,
            parent_id: item.parent_meta_id.clone(),
            movie,
            video: subtitles::Video {
                content_type: item.content_type.clone(),
                id: item.video_id.clone(),
                hash: hints.video_hash.clone(),
                size: hints.video_size,
                filename: hints.filename.clone().or_else(|| subtitles::filename_from_url(url)),
                own: stream.subtitles.clone(),
            },
            target: segments::target(&item.parent_meta_id, &item.video_id, season, episode, movie),
            found: Mutex::default(),
            listed: tokio::sync::Mutex::new(None),
            segments: tokio::sync::OnceCell::new(),
            video_url: url.to_string(),
            video_headers: headers.iter().cloned().collect(),
            loaded_files: Mutex::default(),
            embedded: tokio::sync::OnceCell::new(),
            ear: Mutex::default(),
        }
    }
}

/// Outcome of an auto sync, shown in the subtitle menu.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoSync {
    /// `applied`, `no-reference` (no embedded subtitle), `no-match`, `not-addon` (the selected
    /// subtitle is the file's own), `no-subtitle`; by ear: `applied-by-ear`, `listening` (nothing
    /// sure yet, still listening), `cancelled`, `unavailable`.
    pub status: &'static str,
    pub offset_ms: Option<i64>,
    /// Subtitle speed applied (1 = same frame rate).
    pub speed: Option<f64>,
    /// By ear: an early estimate, still being confirmed.
    pub estimated: Option<bool>,
    /// By ear: parts of the video with their own delay.
    pub parts: Option<usize>,
    /// By ear: `speech detection`, `speech recognition`, `another subtitle` or `remembered`.
    pub method: Option<&'static str>,
}

impl AutoSync {
    fn of(status: &'static str) -> Self {
        Self { status, offset_ms: None, speed: None, estimated: None, parts: None, method: None }
    }
}

/// Applies `film = file x speed + delay`. A delay past the player's limit falls back to
/// `fallback_ms` (the equivalent shift in the middle of the file) at normal speed.
fn apply_timing(state: &AppState, playing: &Playing, delay_ms: i64, speed: f64, fallback_ms: i64) -> Result<(i64, f64), String> {
    let limit = nuvio_player::player::SUBTITLE_DELAY_LIMIT_MS;
    let other_rate = speed.is_finite() && (speed - 1.0).abs() > 1e-6;
    let (delay_ms, speed) = if !other_rate {
        (delay_ms, 1.0)
    } else if delay_ms.abs() <= limit {
        (delay_ms, speed)
    } else {
        (fallback_ms, 1.0)
    };
    let delay_ms = delay_ms.clamp(-limit, limit);
    state.with_player(|p| {
        if p.snapshot().session != playing.session {
            return Err("this playback has ended".into());
        }
        p.execute(&PlayerCommand::SetSubtitleSpeed { speed }).map_err(|e| e.to_string())?;
        p.execute(&PlayerCommand::SetSubtitleDelay { ms: delay_ms }).map_err(|e| e.to_string())
    })?;
    Ok((delay_ms, speed))
}

/// The selected addon subtitle's cues, or the status that says why there are none.
fn selected_cues(state: &AppState, playing: &Playing) -> Result<Result<Vec<nuvio_core::autosync::SyncCue>, AutoSync>, String> {
    let snapshot = state.with_player(|p| Ok(p.snapshot()))?;
    if snapshot.session != playing.session {
        return Err("this playback has ended".into());
    }
    let Some(track) = snapshot.sid.as_deref().filter(|s| *s != "no").and_then(|sid| snapshot.tracks.iter().find(|t| t.kind == "sub" && t.id.to_string() == sid)) else {
        return Ok(Err(AutoSync::of("no-subtitle")));
    };
    let file = track.title.as_ref().and_then(|title| playing.loaded_files.lock().expect("subtitle files").get(title).cloned());
    let Some(file) = file else { return Ok(Err(AutoSync::of("not-addon"))) };
    let text = std::fs::read(&file).map_err(|e| e.to_string())?;
    Ok(Ok(nuvio_core::autosync::parse_cues(&String::from_utf8_lossy(&text), &file.to_string_lossy())))
}

async fn auto_sync(state: &AppState, playing: &Playing) -> Result<AutoSync, String> {
    let target = match selected_cues(state, playing)? {
        Ok(cues) => cues,
        Err(status) => return Ok(status),
    };
    let references = playing
        .embedded
        .get_or_init(|| async {
            if !(playing.video_url.starts_with("http://") || playing.video_url.starts_with("https://")) {
                return Vec::new();
            }
            match nuvio_core::embedded_subs::load_embedded_tracks(&playing.video_url, &playing.video_headers).await {
                Ok(tracks) => tracks.into_iter().map(|t| t.cues).filter(|c| c.len() >= 4).collect(),
                Err(error) => {
                    eprintln!("[autosync] embedded subtitles: {error}");
                    Vec::new()
                }
            }
        })
        .await;
    if references.is_empty() {
        return Ok(AutoSync::of("no-reference"));
    }
    let Some(alignment) = nuvio_core::autosync::compute_alignment_v2(&target, references) else {
        return Ok(AutoSync::of("no-match"));
    };
    // A file made for another frame rate gets its speed too, not just one delay that drifts.
    let (ms, speed) = apply_timing(state, playing, alignment.intercept_ms, alignment.scale, alignment.offset_ms)?;
    eprintln!("[autosync] {ms} ms, speed {speed:.5}, against {} embedded track(s)", references.len());
    Ok(AutoSync { offset_ms: Some(ms), speed: Some(speed), ..AutoSync::of("applied") })
}

/// "Sincronizar automaticamente" of the subtitle menu.
#[tauri::command]
pub async fn player_subtitle_autosync(state: State<'_, AppState>, session: u64) -> Result<AutoSync, String> {
    state.ensure_unlocked()?;
    let playing = playing(&state, session)?;
    auto_sync(&state, &playing).await
}

/// Progress of a sync by ear (0..1), for the bar of the subtitle menu.
#[derive(Clone, Serialize)]
struct EarProgress {
    session: u64,
    progress: f64,
}

/// A later change of a sync by ear (it keeps listening while the video plays).
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct EarChange {
    session: u64,
    /// `synced`, `adjusted`, `withdrawn` or `switched`.
    kind: &'static str,
    delay_ms: Option<i64>,
    speed: Option<f64>,
    parts: Option<usize>,
    title: Option<String>,
}

/// The player and the app, as the sync by ear sees them.
struct EarHost {
    app: AppHandle,
    playing: Arc<Playing>,
    /// mpv title of the subtitle synced (changes when another one is switched to).
    title: Mutex<String>,
    language: Option<String>,
    last_progress: Mutex<Option<std::time::Instant>>,
    /// Alternatives downloaded: key → index in the list of found subtitles.
    downloaded: Mutex<HashMap<String, usize>>,
}

impl EarHost {
    fn snapshot(&self) -> Option<nuvio_player::PlayerSnapshot> {
        let state = self.app.state::<AppState>();
        state.with_player(|p| Ok(p.snapshot())).ok().filter(|s| s.session == self.playing.session)
    }

    fn fetch(&self, url: &str, name: &str) -> Option<Vec<nuvio_core::autosync::SyncCue>> {
        let state = self.app.state::<AppState>();
        let file = tauri::async_runtime::block_on(subtitles::download(&state.addons.client, url, name)).ok()?;
        let text = std::fs::read(&file).ok()?;
        let cues = nuvio_core::autosync::parse_cues(&String::from_utf8_lossy(&text), &file.to_string_lossy());
        (cues.len() >= 20).then_some(cues)
    }
}

impl crate::audio_sync::Host for EarHost {
    fn playhead(&self) -> Option<f64> {
        self.snapshot().map(|s| s.time_pos)
    }

    fn still_shown(&self) -> bool {
        let title = self.title.lock().expect("ear title").clone();
        self.snapshot().is_some_and(|s| s.sid.as_deref().is_some_and(|sid| s.tracks.iter().any(|t| t.kind == "sub" && t.id.to_string() == sid && t.title.as_deref() == Some(title.as_str()))))
    }

    fn apply(&self, speed: f64, delay_ms: i64) -> Option<(f64, i64)> {
        let state = self.app.state::<AppState>();
        apply_timing(&state, &self.playing, delay_ms, speed, delay_ms).ok().map(|(ms, speed)| (speed, ms))
    }

    fn current_delay(&self) -> Option<i64> {
        self.snapshot().map(|s| s.sub_delay_ms)
    }

    fn audio_language(&self) -> Option<String> {
        let s = self.snapshot()?;
        let aid = s.aid.clone()?;
        s.tracks.iter().find(|t| t.kind == "audio" && t.id.to_string() == aid).and_then(|t| t.lang.clone())
    }

    fn alternatives(&self, limit: usize) -> Vec<(String, Vec<nuvio_core::autosync::SyncCue>)> {
        let Some(language) = self.language.clone() else { return Vec::new() };
        let title = self.title.lock().expect("ear title").clone();
        let found = self.playing.found.lock().expect("subtitles found").clone();
        let mut out = Vec::new();
        for (index, f) in found.iter().enumerate() {
            if out.len() >= limit {
                break;
            }
            if f.title == title || !services::playback::language_matches(Some(&f.language), &language) {
                continue;
            }
            if let Some(cues) = self.fetch(&f.url, &format!("{}-alt-{index}", self.playing.session)) {
                let key = format!("alt-{index}");
                self.downloaded.lock().expect("downloaded").insert(key.clone(), index);
                out.push((key, cues));
            }
        }
        out
    }

    fn english_references(&self, limit: usize) -> Vec<(String, Vec<nuvio_core::autosync::SyncCue>)> {
        let title = self.title.lock().expect("ear title").clone();
        let found = self.playing.found.lock().expect("subtitles found").clone();
        let mut out = Vec::new();
        for (index, f) in found.iter().enumerate() {
            if out.len() >= limit {
                return out;
            }
            if f.title == title || !services::playback::language_matches(Some(&f.language), "en") {
                continue;
            }
            if let Some(cues) = self.fetch(&f.url, &format!("{}-ref-{index}", self.playing.session)) {
                out.push((format!("ref-{index}"), cues));
            }
        }
        if out.is_empty() {
            // As Reshaped: English subtitles from the public OpenSubtitles addon when the addons
            // returned none (recognition needs one; only asked with the speech model installed).
            let address = format!("https://opensubtitles-v3.strem.io/subtitles/{}/{}.json", self.playing.video.content_type, self.playing.video.id);
            let state = self.app.state::<AppState>();
            let listed = tauri::async_runtime::block_on(async {
                let bytes = tokio::time::timeout(std::time::Duration::from_secs(15), state.addons.client.get_bytes(&address, 2_000_000)).await.ok()?.ok()?;
                serde_json::from_slice::<serde_json::Value>(&bytes).ok()
            });
            let english: Vec<String> = listed
                .as_ref()
                .and_then(|v| v["subtitles"].as_array())
                .map(|list| list.iter().filter(|s| s["lang"].as_str().is_some_and(|l| services::playback::language_matches(Some(l), "en"))).filter_map(|s| s["url"].as_str().map(str::to_string)).take(limit).collect())
                .unwrap_or_default();
            for (k, url) in english.iter().enumerate() {
                if let Some(cues) = self.fetch(url, &format!("{}-os-{k}", self.playing.session)) {
                    out.push((format!("os-{k}"), cues));
                }
            }
        }
        out
    }

    fn switch_to(&self, key: &str) -> Option<String> {
        let index = *self.downloaded.lock().expect("downloaded").get(key)?;
        let state = self.app.state::<AppState>();
        let title = self.playing.found.lock().expect("subtitles found").get(index)?.title.clone();
        tauri::async_runtime::block_on(load(&state, &self.playing, index)).ok()?;
        *self.title.lock().expect("ear title") = title.clone();
        Some(title)
    }

    fn progress(&self, value: f64) {
        let mut last = self.last_progress.lock().expect("ear progress");
        if value < 1.0 && last.is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(150)) {
            return;
        }
        *last = Some(std::time::Instant::now());
        let _ = self.app.emit("subtitle-sync-progress", EarProgress { session: self.playing.session, progress: value });
    }

    fn changed(&self, change: crate::audio_sync::Change) {
        use crate::audio_sync::Change;
        let session = self.playing.session;
        let event = match change {
            Change::Synced { delay_ms, speed, parts } => EarChange { session, kind: "synced", delay_ms: Some(delay_ms), speed: Some(speed), parts: Some(parts), title: None },
            Change::Adjusted { delay_ms, parts } => EarChange { session, kind: "adjusted", delay_ms: Some(delay_ms), speed: None, parts: Some(parts), title: None },
            Change::Withdrawn => EarChange { session, kind: "withdrawn", delay_ms: None, speed: None, parts: None, title: None },
            Change::Switched { title } => EarChange { session, kind: "switched", delay_ms: None, speed: None, parts: None, title: Some(title) },
        };
        let _ = self.app.emit("subtitle-sync-change", event);
    }
}

/// "Pelo áudio do vídeo" of the subtitle menu: only when the user asks. It answers with the first
/// result, then keeps listening while the video plays (refining the timing and following a delay
/// that changes along the video) until the subtitle changes, the video ends or it is cancelled.
#[tauri::command]
pub async fn player_subtitle_sync_audio(app: AppHandle, state: State<'_, AppState>, session: u64) -> Result<AutoSync, String> {
    state.ensure_unlocked()?;
    let playing = playing(&state, session)?;
    let target = match selected_cues(&state, &playing)? {
        Ok(cues) => cues,
        Err(status) => return Ok(status),
    };
    let snapshot = state.with_player(|p| Ok(p.snapshot()))?;
    let title = snapshot
        .sid
        .as_deref()
        .and_then(|sid| snapshot.tracks.iter().find(|t| t.kind == "sub" && t.id.to_string() == sid))
        .and_then(|t| t.title.clone())
        .unwrap_or_default();
    let language = playing.found.lock().expect("subtitles found").iter().find(|f| f.title == title).map(|f| f.language.clone());
    // A new sync replaces the one still listening.
    let cancel = Arc::new(AtomicBool::new(false));
    if let Some(old) = playing.ear.lock().expect("ear").replace(cancel.clone()) {
        old.store(true, Ordering::Relaxed);
    }
    let headers: Vec<(String, String)> = playing.video_headers.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let _ = app.emit("subtitle-sync-progress", EarProgress { session, progress: 0.01 });
    let url = final_address(&playing.video_url, &headers).await;
    let host = Arc::new(EarHost { app: app.clone(), playing: playing.clone(), title: Mutex::new(title), language: language.clone(), last_progress: Mutex::default(), downloaded: Mutex::default() });
    let request = crate::audio_sync::Request { url, headers, duration: snapshot.duration, target, target_language: language, stream_key: playing.video_url.clone(), speech: crate::speech::installed() };
    let (sender, receiver) = std::sync::mpsc::channel();
    {
        let (cancel, playing) = (cancel.clone(), playing.clone());
        std::thread::Builder::new()
            .name("nuvio-ear-sync".into())
            .spawn(move || {
                crate::audio_sync::run(host, request, cancel.clone(), sender);
                let mut ear = playing.ear.lock().expect("ear");
                if ear.as_ref().is_some_and(|c| Arc::ptr_eq(c, &cancel)) {
                    *ear = None;
                }
                drop(ear);
                crate::speech::release_if_idle();
            })
            .map_err(|e| e.to_string())?;
    }
    let outcome = tokio::task::spawn_blocking(move || receiver.recv()).await.map_err(|e| e.to_string())?.unwrap_or(crate::audio_sync::Outcome::Cancelled);
    let _ = app.emit("subtitle-sync-progress", EarProgress { session, progress: 1.0 });
    Ok(match outcome {
        crate::audio_sync::Outcome::Found { delay_ms, speed, estimated, parts, method } => {
            eprintln!("[autosync] by ear: {delay_ms} ms, speed {speed:.5}, {parts} part(s), {method}{}", if estimated { ", estimate" } else { "" });
            AutoSync { status: "applied-by-ear", offset_ms: Some(delay_ms), speed: Some(speed), estimated: Some(estimated), parts: Some(parts), method: Some(method) }
        }
        crate::audio_sync::Outcome::NoMatch => AutoSync::of("listening"),
        crate::audio_sync::Outcome::Cancelled => AutoSync::of("cancelled"),
        crate::audio_sync::Outcome::Unavailable => AutoSync::of("unavailable"),
    })
}

/// State of the English speech model used by the sync by ear.
#[tauri::command]
pub fn speech_model_state() -> crate::speech::SpeechState {
    crate::speech::state()
}

/// Downloads the speech model (asked from the subtitle menu); progress as `speech-model-progress`.
#[tauri::command]
pub async fn speech_model_download(app: AppHandle) -> Result<crate::speech::SpeechState, String> {
    let emitter = app.clone();
    let last = Mutex::new(None::<std::time::Instant>);
    crate::speech::download(move |value| {
        let mut last = last.lock().expect("speech progress");
        if value < 1.0 && last.is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(200)) {
            return;
        }
        *last = Some(std::time::Instant::now());
        let _ = emitter.emit("speech-model-progress", value);
    })
    .await?;
    Ok(crate::speech::state())
}

#[tauri::command]
pub fn speech_model_remove() -> Result<crate::speech::SpeechState, String> {
    crate::speech::remove()?;
    Ok(crate::speech::state())
}

/// Where an addon's link leads after its redirects, asked once: each stretch heard then goes
/// straight to the video host instead of asking the addon again (some limit how often they are
/// asked). Anything unexpected keeps the link as it is.
async fn final_address(url: &str, headers: &[(String, String)]) -> String {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return url.to_string();
    }
    let Ok(client) = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::limited(10))
        .timeout(std::time::Duration::from_secs(10))
        .build()
    else {
        return url.to_string();
    };
    let mut request = client.get(url).header(reqwest::header::RANGE, "bytes=0-0");
    for (name, value) in headers {
        request = request.header(name.as_str(), value.as_str());
    }
    match request.send().await {
        Ok(response) if response.status().is_success() => response.url().to_string(),
        _ => url.to_string(),
    }
}

/// Stops the sync by ear under way.
#[tauri::command]
pub fn player_subtitle_sync_cancel(state: State<'_, AppState>, session: u64) {
    if let Ok(playing) = playing(&state, session) {
        if let Some(cancel) = playing.ear.lock().expect("ear").as_ref() {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

/// The subtitle language picked by hand, kept for the next episodes of that title while the app
/// runs (`None`: turned off).
#[derive(Debug, Clone)]
pub struct Choice {
    parent_id: String,
    language: Option<String>,
}

fn playing(state: &AppState, session: u64) -> Result<Arc<Playing>, String> {
    let current = state.playing.lock().expect("playing lock").clone();
    current.filter(|p| p.session == session).ok_or_else(|| "this playback has ended".to_string())
}

/// Subtitle languages to select at start: the one picked for this title, else the settings'.
pub fn subtitle_languages(state: &AppState, parent_id: Option<&str>, preferred: Vec<String>) -> Vec<String> {
    let choice = state.subtitle_choice.lock().expect("subtitle choice").clone();
    match choice.filter(|c| Some(c.parent_id.as_str()) == parent_id) {
        Some(choice) => choice.language.into_iter().collect(),
        None => preferred,
    }
}

fn remember(state: &AppState, language: Option<String>) {
    let parent = state.playing.lock().expect("playing lock").as_ref().map(|p| p.parent_id.clone());
    if let Some(parent_id) = parent {
        *state.subtitle_choice.lock().expect("subtitle choice") = Some(Choice { parent_id, language });
    }
}

/// `SetSubtitleTrack` sent by the UI.
pub fn track_chosen(state: &AppState, id: &str) {
    if id == "no" {
        return remember(state, None);
    }
    let Ok(snapshot) = state.with_player(|p| Ok(p.snapshot())) else { return };
    if let Some(track) = snapshot.tracks.iter().find(|t| t.kind == "sub" && t.id.to_string() == id) {
        if let Some(language) = track.lang.clone() {
            remember(state, Some(language));
        }
    }
}

async fn list(state: &AppState, playing: &Playing) -> Result<subtitles::SubtitleList, String> {
    let mut listed = playing.listed.lock().await;
    if let Some(known) = listed.as_ref() {
        return Ok(known.clone());
    }
    let loaded = state.addons.loaded().await?;
    let (found, list) = subtitles::search(&state.addons.client, &loaded.manifests, &playing.video).await;
    *playing.found.lock().expect("subtitles found") = found;
    // An addon that failed is asked again when the menu opens again.
    if list.failed == 0 {
        *listed = Some(list.clone());
    }
    Ok(list)
}

async fn load(state: &AppState, playing: &Playing, index: usize) -> Result<Option<String>, String> {
    let chosen = playing.found.lock().expect("subtitles found").get(index).cloned().ok_or("unknown subtitle")?;
    let file = subtitles::download(&state.addons.client, &chosen.url, &format!("{}-{index}", playing.session)).await?;
    let language = services::playback::normalize_language(&chosen.language).filter(|l| l != "unknown");
    playing.loaded_files.lock().expect("subtitle files").insert(chosen.title.clone(), file.clone());
    let command = PlayerCommand::AddSubtitle {
        url: file.to_string_lossy().into_owned(),
        title: Some(chosen.title),
        lang: language.clone(),
    };
    state.with_player(|p| {
        if p.snapshot().session != playing.session {
            return Err("this playback has ended".into());
        }
        p.execute(&command).map_err(|e| e.to_string())?;
        p.execute(&PlayerCommand::SetSubtitleVisible { visible: true }).map_err(|e| e.to_string())
    })?;
    Ok(language)
}

/// Nothing embedded in a wanted language: the first addon subtitle that has one, unless the user
/// chose something meanwhile (`AddonSubtitleStartupMode`).
pub async fn select_from_addons(app: AppHandle, session: u64, wanted: Vec<String>) {
    let state = app.state::<AppState>();
    let still_off = || {
        state
            .with_player(|p| Ok(p.snapshot()))
            .is_ok_and(|s| s.session == session && s.sid.as_deref().is_none_or(|sid| sid == "no"))
    };
    let choice = |state: &AppState| state.subtitle_choice.lock().expect("subtitle choice").as_ref().map(|c| c.language.clone());
    let before = choice(&state);
    if !still_off() {
        return;
    }
    let Ok(playing) = playing(&state, session) else { return };
    let Ok(list) = list(&state, &playing).await else { return };
    let matched = wanted
        .iter()
        .find_map(|language| list.options.iter().find(|o| services::playback::language_matches(Some(&o.language), language)));
    if let Some(option) = matched {
        if still_off() && choice(&state) == before && load(&state, &playing, option.index).await.is_ok() {
            // As the original: a preferred addon subtitle is synced as soon as it loads.
            tokio::time::sleep(std::time::Duration::from_millis(600)).await;
            let _ = auto_sync(&state, &playing).await;
        }
    }
}

#[tauri::command]
pub async fn player_subtitles(state: State<'_, AppState>, session: u64) -> Result<subtitles::SubtitleList, String> {
    state.ensure_unlocked()?;
    match playing(&state, session) {
        Ok(playing) => list(&state, &playing).await,
        // Live TV and trailers: only the tracks of the file.
        Err(_) => Ok(Default::default()),
    }
}

#[tauri::command]
pub async fn player_subtitle_load(state: State<'_, AppState>, session: u64, index: usize) -> Result<(), String> {
    state.ensure_unlocked()?;
    let playing = playing(&state, session)?;
    let language = load(&state, &playing, index).await?;
    if language.is_some() {
        remember(&state, language);
    }
    Ok(())
}

/// Applies the profile's subtitle style to what is playing (the quick adjustments of the menu).
#[tauri::command]
pub async fn player_subtitle_style(state: State<'_, AppState>) -> Result<(), String> {
    let settings = state.app_store.profile_settings(state.active_profile()).map_err(|e| e.to_string())?.player;
    let font = services::fonts::mpv_font(&state.app_store, &settings.subtitle.font_id);
    let style = services::playback::subtitle_style(&settings, font);
    state.with_player(|p| p.execute(&PlayerCommand::ApplySubtitleStyle { style }).map_err(|e| e.to_string()))
}

#[tauri::command]
pub async fn player_moments(state: State<'_, AppState>, session: u64) -> Result<Moments, String> {
    let Ok(playing) = playing(&state, session) else { return Ok(Moments::default()) };
    let settings = state.app_store.profile_settings(state.active_profile()).map_err(|e| e.to_string())?.player;
    let snapshot = state.with_player(|p| Ok(p.snapshot()))?;
    if snapshot.session != session {
        return Ok(Moments::default());
    }
    let mut found = Vec::new();
    if settings.skip_segments_enabled {
        let services = match &playing.target {
            Some(target) => playing.segments.get_or_init(|| segments::fetch(&state.addons.client, target)).await.clone(),
            None => Vec::new(),
        };
        let chapters: Vec<Chapter> = snapshot.chapters.iter().map(|c| Chapter { time: c.time, title: c.title.clone() }).collect();
        found = skip::merge(skip::from_chapters(&chapters, snapshot.duration, playing.movie), services, playing.movie);
    }
    let threshold = if settings.next_episode_threshold_mode == "MINUTES_BEFORE_END" {
        Threshold::MinutesBeforeEnd(settings.next_episode_threshold_minutes)
    } else {
        Threshold::Percent(settings.next_episode_threshold_percent)
    };
    Ok(skip::plan(&found, snapshot.duration, threshold, &settings.auto_skip_segments))
}
