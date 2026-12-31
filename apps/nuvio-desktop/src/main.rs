//! Nuvio Astra desktop shell (Windows x64): Tauri 2 window + embedded libmpv.
//!
//! The UI talks to Rust only through the typed commands below (no file system, shell or raw
//! network access is exposed to the webview). Stream URLs, headers and tokens stay in Rust.
//! Player state flows back as `player-state` events.
//!
//! Sync commands run on the main thread, which owns the window: every command that creates,
//! moves or destroys a Win32 window is sync for that reason.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod account;
mod api;
mod audio_sync;
mod bench;
#[cfg(windows)]
mod capture;
#[cfg(not(windows))]
#[path = "capture_linux.rs"]
mod capture;
mod manage;
mod p2p;
mod pip;
mod selftest;
mod sources;
#[cfg(windows)]
mod speech;
#[cfg(not(windows))]
#[path = "speech_linux.rs"]
mod speech;
mod services;
mod debrid;
mod downloads;
mod streams;
mod watching;
mod trailer;
mod tmdb;
mod discord;
mod playlists;
mod simkl;
mod mdblist;
mod updater;
mod uitest;

use nuvio_core::client::AddonClient;
use nuvio_player::mpv::MpvApi;
use nuvio_player::{LoadRequest, Player, PlayerCommand, PlayerSnapshot, VideoConfig};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

pub struct AppState {
    api: Mutex<Option<Arc<MpvApi>>>,
    player: Mutex<Option<Player>>,
    session: AtomicU64,
    hwnd: Mutex<isize>,
    pub client: AddonClient,
    pub streams: streams::StreamCache,
    pub video: Mutex<VideoConfig>,
    pub addons: services::addons::AddonContext,
    pub app_store: nuvio_store::nextgen::AppStore,
    /// Watch progress of the current title (saved off the player thread).
    pub progress: services::progress::ProgressTracker,
    /// Manifest loaded by the install preview, installed by `addon_install` without a new request.
    pub pending_addon: Mutex<Option<nuvio_core::manifest::AddonManifest>>,
    /// Nuvio account (session in Rust only) and its sync engine.
    pub account: Arc<nuvio_sync::Engine>,
    /// Wakes the background sync (local changes, profile switch).
    pub sync_wake: Arc<tokio::sync::Notify>,
    pub sync_signals: Arc<account::SyncSignals>,
    /// The picture-in-picture window while it exists (`pip.rs`).
    pub pip: Mutex<Option<tauri::WebviewWindow>>,
    pub pin_gate: Mutex<account::PinGate>,
    /// P2P session (original's Nuvio Engine) of torrent streams.
    pub p2p: Arc<nuvio_p2p::P2pService>,
    /// Stream key and file of the prepared torrent (`torrent_prepare` → `stream_play`).
    pub p2p_prepared: Mutex<Option<(String, nuvio_p2p::PreparedStream)>>,
    /// Player session that plays the P2P stream (its close ends the P2P session).
    pub p2p_session: AtomicU64,
    /// YouTube trailers (resolved on click only).
    pub youtube: nuvio_core::youtube::Extractor,
    /// Update found by the last check (official Tauri updater).
    pub updates: updater::UpdateState,
    /// Program guides of the live channels opened (memory only, bounded).
    pub epg: services::epg::EpgStore,
    /// The movie or episode playing (subtitles, skip buttons).
    pub playing: Mutex<Option<Arc<watching::Playing>>>,
    pub subtitle_choice: Mutex<Option<watching::Choice>>,
    /// Episode lists behind "next episode" in Continue watching.
    pub next_up: services::next_up::Lists,
    pub torbox: nuvio_core::torbox::Torbox,
    /// Real-Debrid, AllDebrid, Premiumize and Debrid-Link (`debrid.rs`).
    pub debrid_client: nuvio_core::debrid::Debrid,
    pub debrid: debrid::Debrid,
    pub downloads: downloads::Downloads,
    /// Content warnings already asked (`services::parental`).
    pub parental: services::parental::Guides,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenRequest {
    pub url: String,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    #[serde(default)]
    pub start_seconds: f64,
}

#[derive(Debug, Deserialize, Clone, Copy)]
pub struct CssRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerInfo {
    pub session: u64,
    pub libmpv_api: String,
}

impl AppState {
    pub fn api(&self) -> Result<Arc<MpvApi>, String> {
        let mut slot = self.api.lock().expect("api lock");
        if let Some(api) = slot.as_ref() {
            return Ok(api.clone());
        }
        let path = nuvio_player::locate_libmpv()
            .ok_or_else(|| "libmpv-2.dll not found (next to the exe or NUVIO_LIBMPV)".to_string())?;
        let api = MpvApi::load(&path).map_err(|e| e.to_string())?;
        *slot = Some(api.clone());
        Ok(api)
    }

    /// Opens a new session, closing the previous one first (one player at a time). Main thread.
    pub fn open(&self, app: &AppHandle, url: String, headers: Vec<(String, String)>, start_seconds: f64) -> Result<PlayerInfo, String> {
        self.open_with_audio(app, url, None, headers, start_seconds)
    }

    /// `open` with a separate audio URL (trailers).
    pub fn open_with_audio(&self, app: &AppHandle, url: String, audio_url: Option<String>, headers: Vec<(String, String)>, start_seconds: f64) -> Result<PlayerInfo, String> {
        let api = self.api()?;
        self.close();
        let session = self.session.fetch_add(1, Ordering::SeqCst) + 1;
        let emitter = app.clone();
        let profile = self.active_profile();
        let saved_changes = std::sync::atomic::AtomicU32::new(0);
        let sink: nuvio_player::SnapshotSink = Arc::new(move |snapshot: &PlayerSnapshot| {
            let state = emitter.state::<AppState>();
            state.progress.observe(snapshot);
            if saved_changes.swap(snapshot.auto_changes, Ordering::SeqCst) != snapshot.auto_changes {
                // Only what the watchdog lowered.
                let (motion, enhancement, picture) = match snapshot.auto_reason {
                    Some("motion") => (Some(snapshot.motion), None, None),
                    Some("effects") => (None, None, Some(snapshot.picture)),
                    _ => (None, Some(snapshot.enhancement), None),
                };
                services::playback::save_improvements(&state.app_store, profile, motion, enhancement, picture);
            }
            let _ = emitter.emit("player-state", snapshot);
        });
        let load = LoadRequest {
            url,
            headers,
            start_seconds,
            paused: false,
            video: self.video.lock().expect("video lock").clone(),
            audio_url,
        };
        #[cfg(windows)]
        let hwnd = *self.hwnd.lock().expect("hwnd lock");
        #[cfg(not(windows))]
        let hwnd = {
            let window = app.get_webview_window("main").ok_or_else(|| "janela principal não encontrada".to_string())?;
            window_native_id(&window)?
        };
        let player = Player::open(api.clone(), hwnd, session, &load, sink).map_err(|e| e.to_string())?;
        *self.player.lock().expect("player lock") = Some(player);
        // WSLg's RAIL keeps the newest top-level surface above older ones. mpv's video window is
        // mapped after the app window, so remap the app once to lift its transparent UI (and the
        // player controls) above the video. On X11/XWayland with a compositor the window manager
        // already keeps the _NET_WM_STATE_BELOW video window below the app.
        #[cfg(not(windows))]
        if std::env::var_os("WSL_DISTRO_NAME").is_some() || std::env::var_os("WSL_INTEROP").is_some() {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.hide();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }
        let (major, minor) = api.client_api_version();
        Ok(PlayerInfo { session, libmpv_api: format!("{major}.{minor}") })
    }

    /// Main thread (destroys the video container).
    pub fn close(&self) {
        *self.playing.lock().expect("playing lock") = None;
        // Take it out first so shutdown (which joins threads) runs without holding the lock.
        let player = self.player.lock().expect("player lock").take();
        // Last position of a tracked title (close, switch to another title, app exit).
        if let Some(player) = &player {
            let snapshot = player.snapshot();
            self.progress.finish(Some(&snapshot));
            p2p::on_player_closed(self, snapshot.session);
        }
        // Dropping moves the video back out of the PiP window, which can then go.
        drop(player);
        pip::close_window(self);
    }

    /// Active profile (NextGen `profiles.json`; changed by `profile_switch`).
    pub fn active_profile(&self) -> i64 {
        self.app_store.profiles().map(|p| p.active).unwrap_or(1)
    }

    pub fn with_player<T>(&self, f: impl FnOnce(&Player) -> Result<T, String>) -> Result<T, String> {
        let guard = self.player.lock().expect("player lock");
        let player = guard.as_ref().ok_or_else(|| "no active player".to_string())?;
        f(player)
    }
}

/// Plays an arbitrary URL (test UI). Main thread.
#[tauri::command]
fn player_open(app: AppHandle, state: tauri::State<'_, AppState>, request: OpenRequest) -> Result<PlayerInfo, String> {
    state.open(&app, request.url, request.headers, request.start_seconds)
}

/// Streams of one title from the installed addons (on demand, never in bulk).
#[tauri::command]
async fn streams_search(
    state: tauri::State<'_, AppState>,
    content_type: String,
    id: String,
    profile: Option<i64>,
) -> Result<Vec<streams::StreamGroup>, String> {
    streams::search(&state.client, &state.streams, &content_type, &id, profile).await
}

/// Plays a stream returned by `streams_search`, with its URL and headers as given by the addon.
/// Main thread.
#[tauri::command]
///
/// `progress`: the movie/episode being played (Details, Library), so its position is saved for the
/// active profile; absent for live TV.
fn stream_play(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    key: String,
    start_seconds: Option<f64>,
    progress: Option<nuvio_store::library::PlaybackItem>,
    previous_finished: Option<bool>,
) -> Result<PlayerInfo, String> {
    let mut stream = state.streams.get(&key).ok_or("unknown stream (search again)")?;
    // Prepared by `torbox_prepare`: the HTTP link of the cached file at TorBox.
    let torbox = state.debrid.link(&key);
    let torrent = match (streams::kind_of(&stream), &torbox) {
        (_, Some(_)) => false,
        (streams::StreamKind::Direct, None) => false,
        // Prepared by `torrent_prepare`: the engine's local HTTP route of the selected file.
        (streams::StreamKind::Torrent, None) => true,
        (streams::StreamKind::Debrid, None) => return Err("Configure o TorBox em Configurações → TorBox para abrir esta fonte.".into()),
        (other, None) => return Err(format!("stream type {other:?} is not playable in this stage")),
    };
    let url = match &torbox {
        Some(link) => {
            stream.behavior_hints.filename = link.filename.clone().or(stream.behavior_hints.filename);
            link.url.clone()
        }
        None if torrent => p2p::prepared_url(&state, &key)?,
        None => stream.playable_direct_url().ok_or("stream has no playable URL")?.to_string(),
    };
    let headers = if torbox.is_some() || torrent { Vec::new() } else { stream.playback_request_headers() };
    play_url(&app, &state, url, headers, &stream, torrent, start_seconds, progress, previous_finished)
}

/// Plays a finished download (its position is saved like the episode's).
#[tauri::command]
fn download_play(app: AppHandle, state: tauri::State<'_, AppState>, id: String, start_seconds: Option<f64>) -> Result<PlayerInfo, String> {
    state.ensure_unlocked()?;
    let (path, progress) = downloads::playable(&state, &id)?;
    let mut stream = nuvio_core::stream::StreamItem { addon_name: "Download".into(), ..Default::default() };
    stream.behavior_hints.filename = path.file_name().map(|n| n.to_string_lossy().into_owned());
    play_url(&app, &state, path.display().to_string(), Vec::new(), &stream, false, start_seconds, progress, None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn play_url(
    app: &AppHandle,
    state: &AppState,
    url: String,
    headers: Vec<(String, String)>,
    stream: &nuvio_core::stream::StreamItem,
    torrent: bool,
    start_seconds: Option<f64>,
    progress: Option<nuvio_store::library::PlaybackItem>,
    previous_finished: Option<bool>,
) -> Result<PlayerInfo, String> {

    // The active profile's player settings (Settings → Reprodução / Áudio / Legendas).
    let profile = state.active_profile();
    let settings = state.app_store.profile_settings(profile).map(|s| s.player).unwrap_or_default();
    // Only movies and episodes (they carry `progress`) get the picture improvements.
    let mut video = match progress {
        Some(_) => services::playback::video_config(&settings),
        None => services::playback::video_config_unenhanced(&settings),
    };
    // Settings → Áudio and → Buffer e cache.
    let extras = state.app_store.profile_settings(profile).map(|s| s.playback).unwrap_or_default();
    video.cache_mb = Some(extras.cache_mb as u32);
    video.back_cache_mb = Some(extras.back_cache_mb as u32);
    video.cache_dir = extras.disk_cache.then(|| state.app_store.dir().join("player-cache")).and_then(|dir| {
        std::fs::create_dir_all(&dir).ok()?;
        Some(dir.display().to_string())
    });
    video.audio_gain_db = extras.audio_gain_db as f64;
    video.downmix = extras.downmix;
    *state.video.lock().expect("video lock") = video;
    if previous_finished == Some(true) {
        state.progress.mark_finished();
    }
    let source_url = url.clone();
    let source_headers = headers.clone();
    let info = state.open(app, url, headers, start_seconds.unwrap_or(0.0))?;
    // "Reutilizar último link": the link of this movie/episode (never a local P2P address).
    if let (Some(item), false) = (&progress, torrent) {
        sources::remember(state, item, &source_url, &source_headers, stream);
    }
    let parent_id = progress.as_ref().map(|item| item.parent_meta_id.clone());
    if let Some(item) = &progress {
        let playing = watching::Playing::new(info.session, item, stream, &source_url, &source_headers);
        *state.playing.lock().expect("playing lock") = Some(Arc::new(playing));
    }
    if torrent {
        state.p2p_session.store(info.session, Ordering::SeqCst);
    }
    if let Some(mut item) = progress {
        // Display names only (no URL): which addon and source were used last time.
        item.provider_name = Some(stream.addon_name.clone());
        item.last_stream_title = stream.name.clone().or_else(|| stream.title.clone());
        state.progress.start(info.session, profile, item, settings.watched_percent);
    }

    let font = services::fonts::mpv_font(&state.app_store, &settings.subtitle.font_id);
    let device = services::playback::device_languages();
    let audio = services::playback::audio_targets(&settings, &device);
    let subtitles = watching::subtitle_languages(&state, parent_id.as_deref(), services::playback::subtitle_targets(&settings, &device));
    let wanted: Vec<String> = subtitles.iter().filter(|language| *language != "forced").cloned().collect();
    for command in services::playback::startup_commands(&settings, &audio, font) {
        let _ = state.with_player(|p| p.execute(&command).map_err(|e| e.to_string()));
    }
    let handle = app.clone();
    let session = info.session;
    std::thread::spawn(move || {
        let state = handle.state::<AppState>();
        services::playback::select_tracks_when_loaded(
            || state.with_player(|p| Ok(p.snapshot())).ok(),
            |command| {
                let _ = state.with_player(|p| p.execute(&command).map_err(|e| e.to_string()));
            },
            session,
            audio,
            subtitles,
            std::time::Duration::from_secs(20),
        );
        if parent_id.is_some() && !wanted.is_empty() {
            // The selection above takes a moment to show in the player's state.
            std::thread::sleep(std::time::Duration::from_millis(700));
            tauri::async_runtime::spawn(watching::select_from_addons(handle.clone(), session, wanted));
        }
    });
    Ok(info)
}

/// Shows the main window maximized the first time (called by the interface after its first paint).
fn show_main_window(window: &tauri::WebviewWindow) {
    if !window.is_visible().unwrap_or(true) {
        let _ = window.maximize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

#[tauri::command]
fn window_ready(window: tauri::WebviewWindow) {
    show_main_window(&window);
    if let Ok(id) = window_native_id(&window) {
        *window.app_handle().state::<AppState>().hwnd.lock().expect("hwnd lock") = id;
    }
}

/// `"selftest"` when the window is driven by the automated player tests (the UI then shows only
/// the video overlay and loads no catalogs), `"uitest"` for the automated UI test (the normal UI
/// plus its driver), `"app"` otherwise.
#[tauri::command]
fn app_mode() -> &'static str {
    if selftest::requested().is_some() {
        "selftest"
    } else if uitest::requested().is_some() {
        "uitest"
    } else {
        "app"
    }
}

#[tauri::command]
fn player_command(state: tauri::State<'_, AppState>, command: PlayerCommand) -> Result<(), String> {
    state.with_player(|p| p.execute(&command).map_err(|e| e.to_string()))?;
    if let PlayerCommand::SetSubtitleTrack { id } = &command {
        watching::track_chosen(&state, id);
    }
    let (motion, enhancement, picture) = match &command {
        PlayerCommand::SetMotion { motion } => (Some(*motion), None, None),
        PlayerCommand::SetEnhancement { enhancement } => (None, Some(*enhancement), None),
        PlayerCommand::SetPicture { picture } => (None, None, Some(*picture)),
        _ => return Ok(()),
    };
    services::playback::save_improvements(&state.app_store, state.active_profile(), motion, enhancement, picture);
    Ok(())
}

/// `rect` in CSS pixels of the webview; `None` = whole window. `scale` = devicePixelRatio.
#[tauri::command]
fn player_video_rect(state: tauri::State<'_, AppState>, rect: Option<CssRect>, scale: f64) -> Result<(), String> {
    state.with_player(|p| {
        p.set_video_rect(rect.map(|r| (r.x * scale, r.y * scale, r.width * scale, r.height * scale)))
            .map_err(|e| e.to_string())
    })
}

#[tauri::command]
fn player_snapshot(state: tauri::State<'_, AppState>) -> Result<PlayerSnapshot, String> {
    state.with_player(|p| Ok(p.snapshot()))
}

#[tauri::command]
fn player_close(state: tauri::State<'_, AppState>) {
    state.close();
}

/// Video settings for the next session (decoder priority, RTX filters), like the original's
/// player settings.
#[tauri::command]
fn player_video_config(state: tauri::State<'_, AppState>, config: VideoConfig) {
    *state.video.lock().expect("video lock") = config;
}

pub fn set_picture_in_picture(app: &AppHandle, state: &AppState, enabled: bool, title: &str) -> Result<(), String> {
    pip::set(app, state, enabled, title)
}

#[tauri::command]
fn window_set_fullscreen(window: tauri::WebviewWindow, fullscreen: bool) -> Result<(), String> {
    window.set_fullscreen(fullscreen).map_err(|e| e.to_string())
}

/// Native window id of the Tauri window (Win32 HWND on Windows, X11 XID on Linux/XWayland).
#[cfg(windows)]
pub fn window_native_id<R: tauri::Runtime>(window: &tauri::WebviewWindow<R>) -> Result<isize, String> {
    window.hwnd().map(|h| h.0 as isize).map_err(|e| e.to_string())
}

#[cfg(not(windows))]
pub fn window_native_id<R: tauri::Runtime>(window: &tauri::WebviewWindow<R>) -> Result<isize, String> {
    use gtk::prelude::WidgetExt;
    use gdkx11::glib::translate::ToGlibPtr;
    let gtk_window = window.gtk_window().map_err(|e| format!("janela GTK indisponível: {e}"))?;
    let gdk_window = gtk_window.window().ok_or_else(|| "janela GTK sem GdkWindow".to_string())?;
    // SAFETY: the GdkWindow is an X11 window (GDK_BACKEND=x11) and lives during this call.
    let raw: *mut gdkx11::gdk::ffi::GdkWindow = gdk_window.to_glib_none().0;
    let xid = unsafe { gdkx11::ffi::gdk_x11_window_get_xid(raw.cast::<gdkx11::ffi::GdkX11Window>()) };
    if xid == 0 {
        return Err("vídeo embutido exige X11/XWayland (GDK_BACKEND=x11)".into());
    }
    Ok(xid as isize)
}

/// Makes the webview background transparent so the video container below shows through.
#[cfg(windows)]
fn make_webview_transparent(window: &tauri::WebviewWindow) -> tauri::Result<()> {
    window.with_webview(|webview| {
        use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2Controller2, COREWEBVIEW2_COLOR};
        use windows::core::Interface;
        let controller = webview.controller();
        if let Ok(controller2) = controller.cast::<ICoreWebView2Controller2>() {
            // SAFETY: COM call on the UI thread (with_webview runs on it).
            let _ = unsafe { controller2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR { R: 0, G: 0, B: 0, A: 0 }) };
        }
    })
}

#[cfg(not(windows))]
fn make_webview_transparent(_window: &tauri::WebviewWindow) -> tauri::Result<()> {
    Ok(())
}

/// Asks WebView2 to lower its memory use (`ICoreWebView2_19::put_MemoryUsageTargetLevel`).
/// Measured in the player self-test before being used by the app.
#[cfg(windows)]
pub fn set_webview_low_memory(window: &tauri::WebviewWindow, low: bool) -> tauri::Result<()> {
    window.with_webview(move |webview| {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            ICoreWebView2_19, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
        };
        use windows::core::Interface;
        // SAFETY: COM calls on the UI thread (with_webview runs on it).
        unsafe {
            if let Ok(core) = webview.controller().CoreWebView2() {
                if let Ok(core19) = core.cast::<ICoreWebView2_19>() {
                    let level = if low { COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW } else { COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL };
                    let _ = core19.SetMemoryUsageTargetLevel(level);
                }
            }
        }
    })
}

#[cfg(not(windows))]
pub fn set_webview_low_memory(_window: &tauri::WebviewWindow, _low: bool) -> tauri::Result<()> {
    Ok(())
}

/// NextGen data store (`%APPDATA%\NuvioNextGen`), migrated once from the current app's data:
/// verified backup first, originals never modified, IDs kept. A failed migration is reported
/// and retried on the next start; the app still opens with what the legacy store provides.
fn open_app_store() -> nuvio_store::nextgen::AppStore {
    let real = nuvio_store::nextgen::default_app_dir().expect("APPDATA");
    // UI test runs work on a copy of the real data (see `uitest::data_dir`).
    let dir = uitest::data_dir(&real).unwrap_or(real);
    let store = nuvio_store::nextgen::AppStore::open(dir).expect(r"data directory (%APPDATA%\NuvioNextGen)");
    match services::addons::legacy_store() {
        Ok(legacy) => match nuvio_store::nextgen::migrate_from_legacy(&store, &legacy) {
            Ok(record) => eprintln!(
                "[nextgen] migration ok: {} backup files, {} profiles, {} live TV favorites, library {} saved / {} progress / {} watched",
                record.backup_files,
                record.profiles,
                record.live_tv_favorites,
                record.library.saved_items,
                record.library.progress_entries,
                record.library.watched_items
            ),
            Err(e) => eprintln!("[nextgen] migration failed (will retry next start): {e}"),
        },
        Err(e) => eprintln!("[nextgen] no legacy data to migrate: {e}"),
    }
    store
}

fn main() {
    // Embedding the libmpv video needs an X11 window: prefer the X11/XWayland backend whenever an
    // X display is available (WSLg, most Wayland desktops with XWayland, Flatpak --socket=x11).
    #[cfg(target_os = "linux")]
    if std::env::var_os("DISPLAY").is_some() && std::env::var_os("NUVIO_ALLOW_WAYLAND").is_none() {
        // SAFETY: called once at process start before any thread is spawned.
        unsafe { std::env::set_var("GDK_BACKEND", "x11") };
    }
    let selftest = selftest::requested();
    tauri::Builder::default()
        .manage({
            let client = AddonClient::new().expect("HTTP client");
            let store = open_app_store();
            AppState {
                api: Mutex::new(None),
                player: Mutex::new(None),
                session: AtomicU64::new(0),
                hwnd: Mutex::new(0),
                addons: services::addons::AddonContext::new(client.clone(), store.dir().to_path_buf()),
                client,
                streams: streams::StreamCache::default(),
                video: Mutex::new(VideoConfig::default()),
                progress: services::progress::ProgressTracker::new(store.dir().to_path_buf()),
                pending_addon: Mutex::new(None),
                account: Arc::new(nuvio_sync::Engine::new(
                    store.dir().to_path_buf(),
                    account::server_config(),
                    // Account the original app's data belongs to (read-only), for the first link.
                    services::addons::legacy_store().ok().and_then(|l| l.profiles().ok().flatten()).map(|p| p.user_id).filter(|u| !u.is_empty()),
                )),
                sync_wake: Arc::new(tokio::sync::Notify::new()),
                sync_signals: Default::default(),
                pip: Default::default(),
                pin_gate: Mutex::new(account::PinGate {
                    locked_active: store.profiles().ok().and_then(|p| p.get(p.active).filter(|x| x.pin_enabled).map(|x| x.index)),
                    ..Default::default()
                }),
                app_store: store,
                p2p: Arc::new(nuvio_p2p::P2pService::default()),
                p2p_prepared: Mutex::new(None),
                p2p_session: AtomicU64::new(0),
                youtube: nuvio_core::youtube::Extractor::new().expect("HTTP client"),
                updates: Default::default(),
                epg: Default::default(),
                playing: Mutex::new(None),
                subtitle_choice: Mutex::new(None),
                next_up: Default::default(),
                torbox: nuvio_core::torbox::Torbox::new().expect("HTTP client"),
                debrid_client: nuvio_core::debrid::Debrid::new().expect("HTTP client"),
                debrid: Default::default(),
                downloads: Default::default(),
                parental: Default::default(),
            }
        })
        // Official Tauri 2 updater: public key from tauri.conf.json, endpoint set per build.
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            player_open,
            streams_search,
            stream_play,
            sources::last_link_play,
            watching::player_subtitle_autosync,
            watching::player_subtitle_sync_audio,
            watching::player_subtitle_sync_cancel,
            watching::speech_model_state,
            watching::speech_model_download,
            watching::speech_model_remove,
            api::parental_guide,
            sources::last_link_has,
            sources::stream_play_youtube,
            sources::stream_open_external,
            player_command,
            player_video_rect,
            player_snapshot,
            player_close,
            player_video_config,
            debrid::torbox_status,
            debrid::torbox_save_key,
            debrid::torbox_remove_key,
            debrid::torbox_check,
            debrid::torbox_prepare,
            debrid::debrid_status,
            debrid::debrid_save_key,
            debrid::debrid_remove_key,
            debrid::debrid_set_preferred,
            downloads::download_start,
            downloads::downloads_list,
            downloads::download_pause,
            downloads::download_resume,
            downloads::download_remove,
            downloads::download_show,
            downloads::downloads_folder,
            downloads::downloads_choose_folder,
            download_play,
            account::app_ready,
            account::welcome_needed,
            account::welcome_done,
            account::account_connect,
            account::profile_pin_refresh,
            watching::player_subtitles,
            watching::player_subtitle_load,
            watching::player_subtitle_style,
            watching::player_moments,
            api::library_next_up,
            pip::player_picture_in_picture,
            pip::pip_ready,
            pip::pip_drag,
            api::subtitle_fonts,
            api::subtitle_font_import,
            api::subtitle_font_remove,
            api::subtitle_font_data,
            window_set_fullscreen,
            api::app_bootstrap,
            api::home_rows,
            api::catalog_page,
            api::search_all,
            api::search_stream,
            api::search_addons,
            api::search_addon_set,
            api::discover_catalogs,
            api::meta_details,
            tmdb::meta_enrich,
            tmdb::ui_language_set,
            tmdb::tmdb_status,
            tmdb::tmdb_save_key,
            tmdb::tmdb_remove_key,
            tmdb::tmdb_entity,
            tmdb::tmdb_entity_titles,
            playlists::m3u_list,
            api::plugins_list,
            api::plugins_add,
            api::plugins_refresh,
            api::plugins_set_enabled,
            api::plugins_set_scraper_enabled,
            api::plugins_remove,
            api::livetv_matches,
            api::livetv_logo,
api::image_bytes,
            api::livetv_match_channels,
            playlists::m3u_add,
            playlists::m3u_remove,
            discord::discord_enabled,
            discord::discord_set_enabled,
            discord::discord_presence,
            simkl::simkl_status,
            simkl::simkl_device_start,
            simkl::simkl_device_poll,
            simkl::simkl_device_cancel,
            simkl::simkl_disconnect,
            simkl::simkl_import,
            mdblist::mdblist_status,
            mdblist::mdblist_save_key,
            mdblist::mdblist_remove_key,
            mdblist::mdblist_open_key_page,
            mdblist::mdblist_ratings,
            api::livetv_channels,
            api::livetv_favorites,
            api::livetv_toggle_favorite,
            api::title_streams,
            api::livetv_resolve,
            api::livetv_epg,
            api::livetv_reload,
            api::settings_get,
            api::settings_set,
            api::library_favorite_keys,
            api::library_favorites,
            api::library_toggle_favorite,
            api::library_remove_favorite,
            api::library_continue_watching,
            api::library_history,
            api::library_remove_history,
            api::library_title_progress,
            api::library_set_watched,
            api::collections_edit,
            api::collections_save,
            manage::addons_list,
            manage::addon_preview,
            manage::addon_install,
            manage::addon_set_enabled,
            manage::addon_remove,
            manage::addon_move,
            manage::addon_refresh,
            manage::addon_configure,
            manage::profiles_list,
            manage::profile_switch,
            manage::profile_create,
            manage::profile_update,
            manage::profile_delete,
            account::account_status,
            account::account_sign_in,
            account::account_sign_up,
            account::account_sign_out,
            account::account_sync_now, account::account_sync_preview,
            account::avatars_catalog,
            account::profile_unlock,
            account::profile_pin_set,
            account::profile_pin_clear,
            trailer::trailer_play,
            trailer::trailer_play_localized,
            updater::update_status,
            updater::update_check,
            updater::update_install,
            p2p::torrent_prepare,
            p2p::torrent_stop,
            p2p::p2p_status,
            p2p::p2p_clear_cache,
            p2p::p2p_cache_size,
            app_mode,
            window_ready,
            uitest::uitest_capture,
            uitest::uitest_report,
            uitest::uitest_phase,
            uitest::uitest_player_property,
            uitest::uitest_store_counts,
            uitest::uitest_process_resources,
            uitest::uitest_native_libraries,
            uitest::uitest_seed_collections,
            uitest::uitest_break_display_sync
        ])
        .setup(move |app| {
            // First of all (before the interface can ask for the addons): addons started from their disk copy are re-checked in the background; when one
            // changed, the screens that use the addons reload (same event as a sync).
            {
                let handle = app.handle().clone();
                services::addons::set_refresher(Box::new(move |urls| {
                    let handle = handle.clone();
                    tauri::async_runtime::spawn(async move {
                        let state = handle.state::<AppState>();
                        state
                            .addons
                            .refresh_from_network(urls, || {
                                // Addons arriving close together reload the screens once.
                                static PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                                if PENDING.swap(true, std::sync::atomic::Ordering::SeqCst) {
                                    return;
                                }
                                let handle = handle.clone();
                                tauri::async_runtime::spawn(async move {
                                    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
                                    PENDING.store(false, std::sync::atomic::Ordering::SeqCst);
                                    let profile = handle.state::<AppState>().active_profile();
                                    // A soft refresh: Home adds what arrived without starting over
                                    // (no scroll jump); other screens read the new list when opened.
                                    let _ = handle.emit("sync-applied", account::SyncApplied { profile, changed: vec!["addons-late".into()] });
                                });
                            })
                            .await;
                    });
                }));
            }
            let builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                .title("Nuvio Astra")
                .inner_size(1280.0, 760.0)
                .min_inner_size(800.0, 480.0)
                // Frameless window: the interface draws its own minimise / maximise / close buttons
                // at the top-right (visible when the pointer reaches the top) and the drag strip.
                .decorations(false)
                // Normal use: created hidden and shown maximized by `window_ready` once the interface
                // has painted (no white/black frame while the webview starts). The automated tests
                // keep the visible fixed-size window they measure.
                .visible(selftest.is_some() || uitest::requested().is_some());
            // WebKitGTK needs an RGBA window + transparent webview background so the X11 video
            // window below it shows through the player "hole" (Windows uses WebView2 COM).
            #[cfg(not(windows))]
            let builder = builder.transparent(true);
            let window = builder.build()?;
            if selftest.is_none() && uitest::requested().is_none() {
                // Safety net: show the window even if the interface never reports.
                let handle = app.handle().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(5));
                    let h = handle.clone();
                    let _ = handle.run_on_main_thread(move || {
                        if let Some(w) = h.get_webview_window("main") {
                            show_main_window(&w);
                        }
                    });
                });
            }
            make_webview_transparent(&window)?;
            let handle = app.handle().clone();
            let signals = app.state::<AppState>().sync_signals.clone();
            app.state::<AppState>().progress.set_notifier(move |_flush| {
                let _ = handle.emit("library-changed", ());
                // Every saved position goes to the account, like the original.
                signals.progress.notify_one();
            });
            app.state::<AppState>().progress.set_scrobbler(simkl::scrobbler(app.handle().clone()));
            discord::start(&app.state::<AppState>());
            if selftest.is_none() && uitest::requested().is_none() {
                account::start_loop(app.handle().clone());
                simkl::import_on_start(app.handle());
            }
            // On Linux the GTK window may not be realized yet here; the id is read again on
            // `window_ready` and when the player opens.
            let hwnd = window_native_id(&window).unwrap_or(0);
            *app.state::<AppState>().hwnd.lock().expect("hwnd lock") = hwnd;
            if uitest::requested().is_some() {
                // Screen captures need the window in front.
                let _ = window.set_always_on_top(true);
            }
            if let Some(request) = selftest.clone() {
                selftest::start(app.handle().clone(), request);
            }
            Ok(())
        })
        .on_window_event(|window, event| match event {
            // The video window follows the main window's geometry and stays right below it.
            tauri::WindowEvent::Resized(_) | tauri::WindowEvent::Moved(_) => {
                let _ = window.app_handle().state::<AppState>().with_player(|p| {
                    p.fit_to_host();
                    Ok(())
                });
            }
            // Back to the app: what other devices changed is fetched.
            tauri::WindowEvent::Focused(true) => {
                let app = window.app_handle().clone();
                let _ = app.state::<AppState>().with_player(|p| {
                    p.fit_to_host();
                    Ok(())
                });
                app.state::<AppState>().sync_signals.focus.notify_one();
                // Coming back from Nuvio: its hero choice shows at once.
                tauri::async_runtime::spawn_blocking(move || account::follow_nuvio(&app));
            }
            // Alt+F4 on PiP: back to the main window (the container must leave it first).
            tauri::WindowEvent::CloseRequested { api, .. } if window.label() == pip::LABEL => {
                api.prevent_close();
                let app = window.app_handle();
                let state = app.state::<AppState>();
                if pip::set(app, &state, false, "").is_err() {
                    pip::close_window(&state);
                }
            }
            tauri::WindowEvent::CloseRequested { api, .. } => {
                if window.label() == "main" && uitest::requested().is_none() && account::send_before_close(window) {
                    api.prevent_close();
                }
            }
            // Release the player (mpv threads, windows, GPU resources) before the app exits.
            // The P2P session (peers, listening socket, engine threads) ends with the app.
            tauri::WindowEvent::Destroyed if window.label() == "main" => {
                let state = window.app_handle().state::<AppState>();
                state.close();
                state.p2p.stop();
            }
            _ => {}
        })
        .run(tauri::generate_context!())
        .expect("error while running Nuvio Astra");
}
