//! Linux/Flatpak implementation of the embedded libmpv player.
//!
//! It keeps the same public contract as the Windows player (types, commands, snapshots), but
//! embeds mpv in an X11 child window of the Tauri window (X11/XWayland; the Flatpak entry
//! forces `GDK_BACKEND=x11` when an X display is available). Image improvements/RTX filters and
//! native picture-in-picture are Windows-only features and are accepted as no-ops/errors here.

use crate::mpv::*;
use crate::picture::Picture;
use crate::{PlayerError};
use serde::{Deserialize, Serialize};
use std::ffi::CStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Motion { #[default] Off, Steady, Fluid }

impl Motion {
    pub fn name(self) -> &'static str {
        match self { Motion::Off => "off", Motion::Steady => "steady", Motion::Fluid => "fluid" }
    }
    pub fn from_name(name: &str) -> Self {
        [Motion::Steady, Motion::Fluid].into_iter().find(|m| m.name() == name).unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Enhancement { #[default] Off, Movies, AnimeFast, AnimeQuality }

impl Enhancement {
    pub fn name(self) -> &'static str {
        match self { Enhancement::Off => "off", Enhancement::Movies => "movies", Enhancement::AnimeFast => "animeFast", Enhancement::AnimeQuality => "animeQuality" }
    }
    pub fn from_name(name: &str) -> Self {
        [Enhancement::Movies, Enhancement::AnimeFast, Enhancement::AnimeQuality].into_iter().find(|e| e.name() == name).unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DecoderPriority { HardwareOnly, #[default] HardwarePreferred, SoftwareOnly }

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VideoConfig {
    pub decoder_priority: DecoderPriority,
    pub nvidia_rtx_super_resolution: bool,
    pub nvidia_rtx_hdr: bool,
    pub motion: Motion,
    pub enhancement: Enhancement,
    pub picture: Picture,
    pub cache_mb: Option<u32>,
    pub back_cache_mb: Option<u32>,
    pub cache_dir: Option<String>,
    pub audio_gain_db: f64,
    pub downmix: bool,
}

#[derive(Debug, Clone)]
pub struct LoadRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub start_seconds: f64,
    pub paused: bool,
    pub video: VideoConfig,
    pub audio_url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ResizeMode { #[default] Fit, Fill, Zoom, Stretch }

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SubtitleStyle {
    pub text_color: String,
    pub background_color: String,
    pub outline_color: String,
    pub outline_enabled: bool,
    pub outline_width: f64,
    pub bold: bool,
    pub font_size_sp: f64,
    pub bottom_offset: i64,
    pub strip_sdh: bool,
    pub use_libass: bool,
    pub override_ass: bool,
    pub italic: bool,
    pub spacing: f64,
    pub blur: f64,
    pub align: String,
    pub font: String,
    pub fonts_dir: Option<String>,
    pub shadow_enabled: bool,
    pub shadow_opacity: i64,
    pub shadow_size: f64,
}

impl Default for SubtitleStyle {
    fn default() -> Self {
        Self {
            text_color: "#FFFFFFFF".into(), background_color: "#00000000".into(), outline_color: "#FF000000".into(),
            outline_enabled: true, outline_width: 2.0, bold: false, font_size_sp: 18.0, bottom_offset: 20,
            strip_sdh: false, use_libass: false, override_ass: false, italic: false, spacing: 0.0, blur: 0.0,
            align: "center".into(), font: "sans-serif".into(), fonts_dir: None, shadow_enabled: false,
            shadow_opacity: 0, shadow_size: 0.0,
        }
    }
}

const SUBTITLE_BOX_PADDING: f64 = 4.0;

impl SubtitleStyle {
    pub fn mpv_font_size(&self) -> f64 { (self.font_size_sp * 3.0).clamp(18.0, 96.0) }
    pub fn mpv_sub_pos(&self) -> i64 { (100 - self.bottom_offset / 2).clamp(0, 150) }
    pub fn mpv_outline_size(&self) -> f64 { if self.outline_enabled { self.outline_width.clamp(0.0, 8.0) } else { 0.0 } }
    pub fn mpv_shadow_color(&self) -> String {
        let alpha = if self.shadow_enabled { (self.shadow_opacity.clamp(0, 100) * 255 / 100) as u8 } else { 0 };
        format!("#{alpha:02X}000000")
    }
    pub fn mpv_box(&self) -> Option<&str> {
        let color = self.background_color.as_str();
        (color.len() == 9 && !color.starts_with("#00")).then_some(color)
    }
    pub fn mpv_shadow_offset(&self) -> f64 { if self.shadow_enabled { self.shadow_size } else { 0.0 } }
}

pub const SUBTITLE_DELAY_LIMIT_MS: i64 = 60_000;
pub const AUDIO_DELAY_LIMIT_MS: i64 = 60_000;
pub const SPEED_MIN: f64 = 0.25;
pub const SPEED_MAX: f64 = 4.0;
pub const VOLUME_MAX: f64 = 200.0;

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub id: i64, pub kind: String, pub title: Option<String>, pub lang: Option<String>, pub codec: Option<String>,
    pub selected: bool, pub external: bool, pub default: bool, pub forced: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Chapter { pub time: f64, pub title: String }

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlayerSnapshot {
    pub session: u64, pub loaded: bool, pub ended: bool, pub paused: bool, pub buffering: bool, pub time_pos: f64,
    pub duration: f64, pub cache_seconds: f64, pub volume: f64, pub mute: bool, pub speed: f64, pub sub_delay_ms: i64,
    pub sub_speed: f64, pub audio_delay_ms: i64, pub sub_visible: bool, pub hwdec_current: Option<String>,
    pub video_codec: Option<String>, pub width: i64, pub height: i64, pub display_width: i64, pub display_height: i64,
    pub fps: f64, pub av_sync: f64, pub dropped_frames: i64, pub decoder_dropped_frames: i64, pub display_fps: f64,
    pub display_rate: f64, pub display_sync: bool, pub delayed_frames: i64, pub aid: Option<String>, pub sid: Option<String>,
    pub tracks: Vec<Track>, pub chapters: Vec<Chapter>, pub picture_in_picture: bool, pub motion: Motion,
    pub enhancement: Enhancement, pub picture: Picture, pub auto_changes: u32, pub auto_reason: Option<&'static str>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum PlayerCommand {
    SetPaused { paused: bool },
    TogglePause,
    Seek { seconds: f64, relative: bool },
    SetVolume { volume: f64 },
    SetMute { mute: bool },
    SetSpeed { speed: f64 },
    SetAudioTrack { id: String },
    SetAudioLanguages { languages: Vec<String> },
    SetSubtitleTrack { id: String },
    AddSubtitle { url: String, #[serde(default)] title: Option<String>, #[serde(default)] lang: Option<String> },
    RemoveExternalSubtitles { select_id: Option<i64> },
    SetSubtitleVisible { visible: bool },
    SetSubtitleDelay { ms: i64 },
    SetSubtitleSpeed { speed: f64 },
    SetAudioDelay { ms: i64 },
    SetAudioGain { db: f64 },
    SetDownmix { stereo: bool },
    FrameStep { back: bool },
    ApplySubtitleStyle { style: SubtitleStyle },
    SetResizeMode { mode: ResizeMode },
    SetMotion { motion: Motion },
    SetEnhancement { enhancement: Enhancement },
    SetPicture { picture: Picture },
    SetCompare { active: bool },
}

const OBSERVED: &[(u64, &str, std::ffi::c_int)] = &[
    (1, "time-pos", FORMAT_DOUBLE), (2, "duration", FORMAT_DOUBLE), (3, "pause", FORMAT_FLAG),
    (4, "paused-for-cache", FORMAT_FLAG), (5, "demuxer-cache-duration", FORMAT_DOUBLE), (6, "volume", FORMAT_DOUBLE),
    (7, "mute", FORMAT_FLAG), (8, "hwdec-current", FORMAT_STRING), (9, "video-codec", FORMAT_STRING),
    (10, "width", FORMAT_INT64), (11, "height", FORMAT_INT64), (12, "estimated-vf-fps", FORMAT_DOUBLE),
    (13, "frame-drop-count", FORMAT_INT64), (14, "decoder-frame-drop-count", FORMAT_INT64), (15, "aid", FORMAT_STRING),
    (16, "sid", FORMAT_STRING), (17, "track-list", FORMAT_NONE), (18, "eof-reached", FORMAT_FLAG),
    (19, "speed", FORMAT_DOUBLE), (20, "sub-delay", FORMAT_DOUBLE), (21, "audio-delay", FORMAT_DOUBLE),
    (22, "sub-visibility", FORMAT_FLAG), (23, "avsync", FORMAT_DOUBLE), (24, "video-out-params/dw", FORMAT_INT64),
    (25, "video-out-params/dh", FORMAT_INT64), (26, "chapter-list", FORMAT_NONE), (27, "estimated-display-fps", FORMAT_DOUBLE),
    (29, "vo-delayed-frame-count", FORMAT_INT64), (30, "display-fps", FORMAT_DOUBLE), (31, "sub-speed", FORMAT_DOUBLE),
];

const EMIT_INTERVAL: Duration = Duration::from_millis(250);
pub type SnapshotSink = Arc<dyn Fn(&PlayerSnapshot) + Send + Sync>;

#[derive(Debug, Clone, PartialEq)]
struct AppliedSubtitleStyle {
    use_libass: bool, text_color: String, background_color: String, outline_color: String, outline_size: f64,
    bold: bool, font_size: f64, position: i64, strip_sdh: bool,
}

pub fn load_options(request: &LoadRequest) -> String {
    let mut options = Vec::new();
    if request.start_seconds > 0.0 { options.push(format!("start={:.3}", request.start_seconds)); }
    if let Some(audio) = request.audio_url.as_deref().filter(|a| !a.is_empty()) {
        options.push(format!("audio-files=%{}%{audio}", audio.len()));
    }
    options.join(",")
}

pub const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

pub fn user_agent_for(request: &LoadRequest) -> Option<&'static str> {
    let has_agent = request.headers.iter().any(|(name, value)| name.trim().eq_ignore_ascii_case("user-agent") && !value.trim().is_empty());
    let youtube = request.url.contains("googlevideo.com") || request.url.contains("youtube.com");
    (!has_agent && !youtube && (request.url.starts_with("http://") || request.url.starts_with("https://"))).then_some(BROWSER_USER_AGENT)
}

pub fn safe_log_line(line: &str) -> String {
    let words: Vec<String> = line.split_whitespace().map(|w| {
        if w.contains("://") || w.starts_with("www.") { "<link>".to_string() }
        else if w.len() > 2 && w.as_bytes()[1] == b':' && (w.as_bytes()[2] == b'\\' || w.as_bytes()[2] == b'/') { "<arquivo>".to_string() }
        else { w.to_string() }
    }).collect();
    let mut text = words.join(" ");
    if text.chars().count() > 180 { text = text.chars().take(180).collect::<String>() + "…"; }
    text
}

pub fn failure_detail(lines: &[String]) -> Option<String> {
    const STRONG: &[&str] = &["http error", "server returned", "certificate", "tls", "ssl"];
    const TELLING: &[&str] = &["http error", "server returned", "forbidden", "not found", "unauthorized", "tls", "ssl", "certificate", "timed out", "timeout", "connection", "refused", "resolve", "invalid data", "end of file", "no such", "too many", "unavailable"];
    let useful: Vec<&String> = lines.iter().filter(|l| {
        let l = l.to_ascii_lowercase();
        !l.trim().is_empty() && !l.contains("<link>.") && !l.starts_with("[ytdl_hook]") && !l.contains("exiting") && !l.contains("failed to open <link>")
    }).collect();
    let has = |l: &str, words: &[&str]| { let l = l.to_ascii_lowercase(); words.iter().any(|w| l.contains(w)) };
    useful.iter().rev().find(|l| has(l, STRONG)).or_else(|| useful.iter().rev().find(|l| has(l, TELLING))).or_else(|| useful.last()).map(|l| l.to_string())
}

pub fn http_header_lines(headers: &[(String, String)]) -> Vec<String> {
    headers.iter().filter_map(|(name, value)| {
        let (name, value) = (name.trim(), value.trim());
        (!name.is_empty() && !value.is_empty()).then(|| format!("{name}: {value}"))
    }).collect()
}

pub fn shader_cache_dir() -> Option<String> {
    let base = std::env::var_os("XDG_CACHE_HOME").map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".cache")))?;
    let dir = base.join("NuvioNextGen").join("mpv-shaders");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.to_string_lossy().into_owned())
}

fn startup_options(video: &VideoConfig) -> Vec<(String, String)> {
    let mut o = Vec::new();
    let mut set = |k: &str, v: &str| o.push((k.to_string(), v.to_string()));
    set("config", "no"); set("terminal", "no"); set("osc", "no");
    set("input-default-bindings", "no"); set("input-vo-keyboard", "no"); set("input-cursor", "no"); set("cursor-autohide", "no");
    set("keep-open", "yes"); set("idle", "yes"); set("volume-max", "200");
    // The plain X11 output is the last-resort fallback for systems without usable OpenGL/EGL
    // (software rendering in VMs, remote sessions, WSLg without DRM access).
    set("vo", "gpu-next,gpu,x11");
    set("gpu-api", "auto");
    match video.decoder_priority {
        DecoderPriority::SoftwareOnly => { set("hwdec", "no"); set("vd-lavc-software-fallback", "yes"); }
        DecoderPriority::HardwareOnly => { set("hwdec", "auto-safe"); set("vd-lavc-software-fallback", "no"); }
        DecoderPriority::HardwarePreferred => { set("hwdec", "auto-safe"); set("vd-lavc-software-fallback", "yes"); }
    }
    set("hwdec-codecs", "all"); set("target-colorspace-hint", "yes");
    set("tone-mapping", "bt.2390"); set("dither-depth", "auto");
    set("deband", "yes"); set("scale", "spline36"); set("cscale", "spline36");
    set("demuxer-max-bytes", &format!("{}MiB", video.cache_mb.unwrap_or(150).clamp(16, 4096)));
    set("demuxer-max-back-bytes", &format!("{}MiB", video.back_cache_mb.unwrap_or(50).clamp(8, 2048)));
    if let Some(dir) = video.cache_dir.as_deref().filter(|d| !d.is_empty()) { set("cache-on-disk", "yes"); set("demuxer-cache-dir", dir); }
    if video.downmix { set("audio-channels", "stereo"); }
    if video.audio_gain_db > 0.0 { set("af", &format!("@gain:lavfi=[volume={:.1}dB]", video.audio_gain_db.clamp(0.0, 10.0))); }
    if let Some(cache) = shader_cache_dir() { set("gpu-shader-cache-dir", &cache); }
    o
}

mod x11 {
    use std::ffi::CString;
    use std::sync::OnceLock;
    use x11_dl::xlib::{
        Atom, Below, Display, InputHint, IsViewable, PropModeReplace, Window, XWindowAttributes, XWindowChanges, XWMHints, Xlib,
        CWSibling, CWStackMode, XA_ATOM,
    };

    // mpv renders into a managed top-level window placed at the app window's geometry and kept by
    // the window manager below it (_NET_WM_STATE_BELOW). The Tauri window is transparent on Linux
    // (RGBA visual + transparent WebKit background), so the video shows through the player "hole"
    // and the HTML controls stay above it, exactly like the Windows WebView2 layering. On WSLg the
    // app window is remapped once after the video window is mapped (see AppState::open).
    struct XState {
        xlib: Xlib,
        display: usize,
        root: Window,
    }
    // SAFETY: the Xlib connection is used from the Tauri main thread (create/layout/destroy/rect);
    // no other thread touches it concurrently.
    unsafe impl Send for XState {}
    unsafe impl Sync for XState {}
    static X11: OnceLock<XState> = OnceLock::new();

    fn open() -> Result<&'static XState, String> {
        if let Some(state) = X11.get() {
            return Ok(state);
        }
        let xlib = Xlib::open().map_err(|e| format!("X11: {e}"))?;
        let display = unsafe { (xlib.XOpenDisplay)(std::ptr::null()) };
        if display.is_null() {
            return Err("XOpenDisplay falhou (exige X11/XWayland; use GDK_BACKEND=x11)".into());
        }
        let root = unsafe { (xlib.XDefaultRootWindow)(display) };
        let _ = X11.set(XState { xlib, display: display as usize, root });
        Ok(X11.get().expect("X11 state"))
    }

    fn display_of(state: &XState) -> *mut Display {
        state.display as *mut Display
    }

    #[derive(Clone, Copy)]
    struct Placement {
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        viewable: bool,
        /// Top-level child of root that contains the app window (the WM frame, or the app itself).
        frame: Window,
    }

    unsafe fn placement_of(xlib: &Xlib, display: *mut Display, host: Window, root: Window) -> Placement {
        let mut attrs: XWindowAttributes = unsafe { std::mem::zeroed() };
        if unsafe { (xlib.XGetWindowAttributes)(display, host, &mut attrs) } == 0 {
            return Placement { x: 0, y: 0, w: 0, h: 0, viewable: false, frame: host };
        }
        let (mut ax, mut ay, mut child): (i32, i32, Window) = (0, 0, 0);
        unsafe { (xlib.XTranslateCoordinates)(display, host, root, 0, 0, &mut ax, &mut ay, &mut child) };
        let w = attrs.width.max(0) as u32;
        let h = attrs.height.max(0) as u32;
        Placement {
            x: ax,
            y: ay,
            w,
            h,
            viewable: attrs.map_state == IsViewable && w > 0 && h > 0,
            frame: if child != 0 { child } else { host },
        }
    }

    unsafe fn atom(xlib: &Xlib, display: *mut Display, name: &str) -> Atom {
        let name = CString::new(name).expect("atom name");
        unsafe { (xlib.XInternAtom)(display, name.as_ptr(), 0) }
    }

    unsafe fn set_atom_list(xlib: &Xlib, display: *mut Display, window: Window, property: &str, values: &[Atom]) {
        let prop = unsafe { atom(xlib, display, property) };
        unsafe {
            (xlib.XChangeProperty)(
                display,
                window,
                prop,
                XA_ATOM as u64,
                32,
                PropModeReplace,
                values.as_ptr() as *const u8,
                values.len() as i32,
            );
        }
    }

    unsafe fn set_player_hints(xlib: &Xlib, display: *mut Display, window: Window) {
        let name = CString::new("Nuvio Astra Player").expect("window title");
        unsafe { (xlib.XStoreName)(display, window, name.as_ptr()) };
        // Motif hints: no decorations/title bar.
        let motif = unsafe { atom(xlib, display, "_MOTIF_WM_HINTS") };
        let decorations: [std::ffi::c_long; 5] = [2, 0, 0, 0, 0];
        unsafe {
            (xlib.XChangeProperty)(
                display,
                window,
                motif,
                motif,
                32,
                PropModeReplace,
                decorations.as_ptr() as *const u8,
                5,
            );
        }
        // Keep the video window below the normal app window and out of taskbars/pagers.
        let states = [
            unsafe { atom(xlib, display, "_NET_WM_STATE_BELOW") },
            unsafe { atom(xlib, display, "_NET_WM_STATE_SKIP_TASKBAR") },
            unsafe { atom(xlib, display, "_NET_WM_STATE_SKIP_PAGER") },
        ];
        unsafe { set_atom_list(xlib, display, window, "_NET_WM_STATE", &states) };
        let kinds = [unsafe { atom(xlib, display, "_NET_WM_WINDOW_TYPE_NORMAL") }];
        unsafe { set_atom_list(xlib, display, window, "_NET_WM_WINDOW_TYPE", &kinds) };
        // Never take keyboard focus from the app window.
        let mut wm_hints: XWMHints = unsafe { std::mem::zeroed() };
        wm_hints.flags = InputHint;
        wm_hints.input = 0;
        unsafe { (xlib.XSetWMHints)(display, window, &mut wm_hints) };
    }

    pub fn create(host: u64) -> Result<(u64, u32, u32), String> {
        let state = open()?;
        let (xlib, display) = (&state.xlib, display_of(state));
        let host_win = host as Window;
        let p = unsafe { placement_of(xlib, display, host_win, state.root) };
        let (w, h) = if p.viewable { (p.w, p.h) } else { (1280, 760) };
        let (x, y) = if p.viewable { (p.x, p.y) } else { (0, 0) };
        let window = unsafe { (xlib.XCreateSimpleWindow)(display, state.root, x, y, w, h, 0, 0, 0) };
        if window == 0 {
            return Err("não foi possível criar a janela do vídeo (X11)".into());
        }
        unsafe {
            set_player_hints(xlib, display, window);
            if p.viewable {
                let mut changes: XWindowChanges = std::mem::zeroed();
                changes.sibling = p.frame;
                changes.stack_mode = Below;
                (xlib.XConfigureWindow)(display, window, (CWSibling | CWStackMode) as u32, &mut changes);
            }
            (xlib.XMapWindow)(display, window);
            (xlib.XSync)(display, 0);
        }
        Ok((window as u64, w, h))
    }

    /// Follows the app window at `rect` (physical pixels inside the host) or the whole host when
    /// `None`. When the app is not viewable (minimized) the video window is parked off-screen.
    pub fn layout(container: u64, host: u64, rect: Option<(f64, f64, f64, f64)>) -> (u32, u32) {
        let Ok(state) = open() else { return (0, 0) };
        let (xlib, display) = (&state.xlib, display_of(state));
        let p = unsafe { placement_of(xlib, display, host as Window, state.root) };
        if !p.viewable {
            unsafe {
                (xlib.XMoveWindow)(display, container as Window, -20000, -20000);
                (xlib.XFlush)(display);
            }
            return (p.w, p.h);
        }
        let (rx, ry, rw, rh) = match rect {
            Some((x, y, w, h)) => {
                let max_x = p.w.saturating_sub(1) as f64;
                let max_y = p.h.saturating_sub(1) as f64;
                let x = x.round().clamp(0.0, max_x);
                let y = y.round().clamp(0.0, max_y);
                let w = w.round().clamp(1.0, p.w as f64 - x) as u32;
                let h = h.round().clamp(1.0, p.h as f64 - y) as u32;
                (x as i32, y as i32, w.max(1), h.max(1))
            }
            None => (0, 0, p.w, p.h),
        };
        unsafe {
            (xlib.XMoveResizeWindow)(display, container as Window, p.x + rx, p.y + ry, rw, rh);
            (xlib.XFlush)(display);
        }
        (rw, rh)
    }

    unsafe extern "C" fn ignore_x_error(_: *mut Display, _: *mut x11_dl::xlib::XErrorEvent) -> i32 { 0 }

    pub fn destroy(container: u64) {
        let Ok(state) = open() else { return };
        let (xlib, display) = (&state.xlib, display_of(state));
        unsafe {
            // The X server/WM may already be tearing windows down on exit; never abort on BadWindow.
            let previous = (xlib.XSetErrorHandler)(Some(ignore_x_error));
            (xlib.XDestroyWindow)(display, container as Window);
            (xlib.XSync)(display, 0);
            (xlib.XSetErrorHandler)(previous);
        }
    }
}

pub struct Player {
    mpv: Option<Arc<Mpv>>,
    host: isize,
    container: isize,
    stop: Arc<AtomicBool>,
    events: Option<JoinHandle<()>>,
    snapshot: Arc<Mutex<PlayerSnapshot>>,
    applied_style: Mutex<Option<AppliedSubtitleStyle>>,
    video_rect: Mutex<Option<(f64, f64, f64, f64)>>,
    resize_mode: Mutex<ResizeMode>,
}

impl Player {
    pub fn open(api: Arc<MpvApi>, host_hwnd: isize, session: u64, request: &LoadRequest, sink: SnapshotSink) -> Result<Self, PlayerError> {
        let (container, _, _) = x11::create(host_hwnd as u64).map_err(PlayerError::Mpv)?;
        match Self::start(api, host_hwnd, container as isize, session, request, sink) {
            Ok(player) => Ok(player),
            Err(error) => { x11::destroy(container); Err(error) }
        }
    }

    fn start(api: Arc<MpvApi>, host: isize, container: isize, session: u64, request: &LoadRequest, sink: SnapshotSink) -> Result<Self, PlayerError> {
        let mpv = Arc::new(Mpv::create(api)?);
        for (name, value) in startup_options(&request.video) { mpv.set_option(&name, &value)?; }
        let headers = http_header_lines(&request.headers);
        if !headers.is_empty() { mpv.set_option_string_list("http-header-fields", &headers)?; }
        if let Some(agent) = user_agent_for(request) { mpv.set_option("user-agent", agent)?; }
        mpv.set_option_i64("wid", container as i64)?;
        mpv.initialize()?;
        for &(id, name, format) in OBSERVED { mpv.observe(id, name, format)?; }
        let _ = mpv.request_log_messages("warn");
        let snapshot = Arc::new(Mutex::new(PlayerSnapshot {
            session, sub_visible: true, speed: 1.0, sub_speed: 1.0, motion: request.video.motion,
            enhancement: Enhancement::Off, picture: Picture::default(), ..Default::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let events = {
            let (mpv, stop, snapshot) = (mpv.clone(), stop.clone(), snapshot.clone());
            std::thread::Builder::new().name("nuvio-mpv-events".into())
                .spawn(move || event_loop(mpv, stop, snapshot, sink))
                .map_err(|e| PlayerError::Mpv(format!("event thread: {e}")))?
        };
        let player = Self {
            mpv: Some(mpv), host, container, stop, events: Some(events), snapshot,
            applied_style: Mutex::new(None), video_rect: Mutex::new(None), resize_mode: Mutex::new(ResizeMode::Fit),
        };
        player.apply_subtitle_style(&SubtitleStyle::default())?;
        player.load(request)?;
        Ok(player)
    }

    fn mpv(&self) -> &Mpv { self.mpv.as_deref().expect("player used after shutdown") }

    pub fn load(&self, request: &LoadRequest) -> Result<(), PlayerError> {
        let mpv = self.mpv();
        mpv.set_property("pause", if request.paused { "yes" } else { "no" })?;
        if let Some(agent) = user_agent_for(request) { let _ = mpv.set_property("user-agent", agent); }
        // libmpv 0.37 (Ubuntu 24.04 runtime base) rejects the 4th `loadfile` argument (`options`)
        // with "invalid parameter"; set the per-file start/audio-files as properties instead,
        // which works on both old and new libmpv.
        if request.start_seconds > 0.0 {
            mpv.set_property("start", &format!("{:.3}", request.start_seconds))?;
        } else {
            let _ = mpv.set_property("start", "none");
        }
        if let Some(audio) = request.audio_url.as_deref().filter(|a| !a.is_empty()) {
            mpv.set_property("audio-files", audio)?;
        } else {
            let _ = mpv.set_property("audio-files", "");
        }
        mpv.command(&["loadfile", &request.url, "replace"])
    }

    pub fn snapshot(&self) -> PlayerSnapshot { self.snapshot.lock().expect("snapshot lock").clone() }

    pub fn execute(&self, command: &PlayerCommand) -> Result<(), PlayerError> {
        let mpv = self.mpv();
        match command {
            PlayerCommand::SetPaused { paused } => mpv.set_property("pause", if *paused { "yes" } else { "no" }),
            PlayerCommand::TogglePause => mpv.command(&["cycle", "pause"]),
            PlayerCommand::Seek { seconds, relative } => mpv.command(&["seek", &format!("{seconds:.3}"), if *relative { "relative+exact" } else { "absolute+exact" }]),
            PlayerCommand::SetVolume { volume } => mpv.set_property_f64("volume", volume.clamp(0.0, VOLUME_MAX)),
            PlayerCommand::SetMute { mute } => mpv.set_property("mute", if *mute { "yes" } else { "no" }),
            PlayerCommand::SetSpeed { speed } => mpv.set_property_f64("speed", speed.clamp(SPEED_MIN, SPEED_MAX)),
            PlayerCommand::SetAudioTrack { id } => mpv.set_property("aid", id),
            PlayerCommand::SetAudioLanguages { languages } => { mpv.set_property("alang", &languages.join(","))?; mpv.set_property("aid", "auto") }
            PlayerCommand::SetSubtitleTrack { id } => { let _ = mpv.set_property_f64("sub-speed", 1.0); mpv.set_property("sid", id) }
            PlayerCommand::AddSubtitle { url, title, lang } => {
                let _ = mpv.set_property_f64("sub-speed", 1.0);
                let mut args = vec!["sub-add", url.as_str(), "select"];
                args.extend(title.as_deref());
                if title.is_some() { args.extend(lang.as_deref()); }
                if url.is_empty() { Ok(()) } else { mpv.command(&args) }
            }
            PlayerCommand::RemoveExternalSubtitles { select_id } => {
                let count = mpv.get_i64("track-list/count").unwrap_or(0);
                for index in (0..count).rev() {
                    let p = format!("track-list/{index}");
                    let is_external_sub = mpv.get_string(&format!("{p}/type")).as_deref() == Some("sub") && mpv.get_flag(&format!("{p}/external")).unwrap_or(false);
                    if is_external_sub {
                        if let Some(id) = mpv.get_i64(&format!("{p}/id")).filter(|id| *id >= 0) { mpv.command(&["sub-remove", &id.to_string()])?; }
                    }
                }
                match select_id {
                    Some(id) if *id >= 0 => mpv.set_property("sid", &id.to_string()),
                    _ => mpv.set_property("sid", "no"),
                }
            }
            PlayerCommand::SetSubtitleVisible { visible } => mpv.set_property("sub-visibility", if *visible { "yes" } else { "no" }),
            PlayerCommand::SetSubtitleDelay { ms } => mpv.set_property_f64("sub-delay", (*ms).clamp(-SUBTITLE_DELAY_LIMIT_MS, SUBTITLE_DELAY_LIMIT_MS) as f64 / 1000.0),
            PlayerCommand::SetSubtitleSpeed { speed } => { let speed = if speed.is_finite() { speed.clamp(0.9, 1.1) } else { 1.0 }; mpv.set_property_f64("sub-speed", speed) }
            PlayerCommand::SetAudioDelay { ms } => mpv.set_property_f64("audio-delay", (*ms).clamp(-AUDIO_DELAY_LIMIT_MS, AUDIO_DELAY_LIMIT_MS) as f64 / 1000.0),
            PlayerCommand::SetAudioGain { db } => {
                let db = db.clamp(0.0, 10.0);
                if db <= 0.0 { let _ = mpv.command(&["af", "remove", "@gain"]); Ok(()) }
                else { mpv.command(&["af", "add", &format!("@gain:lavfi=[volume={db:.1}dB]")]) }
            }
            PlayerCommand::SetDownmix { stereo } => mpv.set_property("audio-channels", if *stereo { "stereo" } else { "auto-safe" }),
            PlayerCommand::FrameStep { back } => mpv.command(&[if *back { "frame-back-step" } else { "frame-step" }]),
            PlayerCommand::ApplySubtitleStyle { style } => self.apply_subtitle_style(style),
            PlayerCommand::SetResizeMode { mode } => { *self.resize_mode.lock().expect("mode lock") = *mode; self.apply_resize_mode(*mode) }
            PlayerCommand::SetMotion { motion } => { self.snapshot.lock().expect("snapshot lock").motion = *motion; Ok(()) }
            PlayerCommand::SetEnhancement { enhancement } => { self.snapshot.lock().expect("snapshot lock").enhancement = *enhancement; Ok(()) }
            PlayerCommand::SetPicture { picture } => { self.snapshot.lock().expect("snapshot lock").picture = picture.sanitized(); Ok(()) }
            PlayerCommand::SetCompare { active: _ } => Ok(()),
        }
    }

    fn apply_resize_mode(&self, mode: ResizeMode) -> Result<(), PlayerError> {
        let mpv = self.mpv();
        let (keepaspect, panscan) = match mode {
            ResizeMode::Fit => ("yes", "0.0"), ResizeMode::Fill | ResizeMode::Zoom => ("yes", "1.0"), ResizeMode::Stretch => ("no", "0.0"),
        };
        mpv.set_property("keepaspect", keepaspect)?;
        mpv.set_property("panscan", panscan)?;
        mpv.set_property("video-unscaled", "no")
    }

    pub fn apply_subtitle_style(&self, style: &SubtitleStyle) -> Result<(), PlayerError> {
        let mpv = self.mpv();
        let next = AppliedSubtitleStyle {
            use_libass: style.use_libass,
            text_color: Some(style.text_color.clone()).filter(|c| !c.is_empty()).unwrap_or_else(|| "#FFFFFFFF".into()),
            background_color: Some(style.background_color.clone()).filter(|c| !c.is_empty()).unwrap_or_else(|| "#00000000".into()),
            outline_color: Some(style.outline_color.clone()).filter(|c| !c.is_empty()).unwrap_or_else(|| "#FF000000".into()),
            outline_size: style.mpv_outline_size(), bold: style.bold, font_size: style.mpv_font_size(),
            position: style.mpv_sub_pos(), strip_sdh: style.strip_sdh,
        };
        let mut applied = self.applied_style.lock().expect("style lock");
        let prev = applied.as_ref();
        let mode_changed = prev.is_none_or(|p| p.use_libass != next.use_libass);
        let changed = |f: fn(&AppliedSubtitleStyle, &AppliedSubtitleStyle) -> bool| mode_changed || prev.is_none_or(|p| f(p, &next));
        if mode_changed { let _ = mpv.set_property("sub-ass-override", "no"); let _ = mpv.command(&["change-list", "sub-ass-style-overrides", "clr", ""]); }
        if changed(|p, n| p.font_size != n.font_size) { let _ = mpv.set_property_f64("sub-scale", 1.0); let _ = mpv.set_property_f64("sub-font-size", next.font_size); }
        if changed(|p, n| p.position != n.position) { let _ = mpv.set_property("sub-pos", &next.position.to_string()); }
        if changed(|p, n| p.text_color != n.text_color) { let _ = mpv.set_property("sub-color", &next.text_color); }
        if changed(|p, n| p.background_color != n.background_color) {
            let border = if next.background_color.starts_with("#00") { "outline-and-shadow" } else { "background-box" };
            let _ = mpv.set_property("sub-border-style", border);
        }
        if changed(|p, n| p.outline_color != n.outline_color) { let _ = mpv.set_property("sub-outline-color", &next.outline_color); }
        if changed(|p, n| p.bold != n.bold) { let _ = mpv.set_property("sub-bold", if next.bold { "yes" } else { "no" }); }
        if changed(|p, n| p.outline_size != n.outline_size) { let _ = mpv.set_property_f64("sub-outline-size", next.outline_size); }
        if prev.is_none_or(|p| p.strip_sdh != next.strip_sdh) {
            let flag = if next.strip_sdh { "yes" } else { "no" };
            let _ = mpv.set_property("sub-filter-sdh", flag); let _ = mpv.set_property("sub-filter-sdh-harder", flag);
        }
        *applied = Some(next);
        drop(applied);
        let _ = mpv.set_property("sub-ass-override", if style.override_ass { "force" } else { "no" });
        let _ = mpv.set_property("sub-italic", if style.italic { "yes" } else { "no" });
        let _ = mpv.set_property_f64("sub-spacing", style.spacing.clamp(0.0, 10.0));
        let _ = mpv.set_property_f64("sub-blur", style.blur.clamp(0.0, 20.0));
        let _ = mpv.set_property("sub-align-x", if matches!(style.align.as_str(), "left" | "right") { style.align.as_str() } else { "center" });
        if let Some(dir) = style.fonts_dir.as_deref().filter(|d| !d.is_empty()) { let _ = mpv.set_property("sub-fonts-dir", dir); }
        let _ = mpv.set_property("sub-font", &style.font);
        let (color, offset) = match style.mpv_box() { Some(color) => (color.to_string(), SUBTITLE_BOX_PADDING), None => (style.mpv_shadow_color(), style.mpv_shadow_offset()) };
        let _ = mpv.set_property("sub-back-color", &color);
        let _ = mpv.set_property_f64("sub-shadow-offset", offset); Ok(())
    }

    pub fn set_video_rect(&self, rect: Option<(f64, f64, f64, f64)>) -> Result<(), PlayerError> {
        *self.video_rect.lock().expect("rect lock") = rect;
        x11::layout(self.container as u64, self.host as u64, rect);
        Ok(())
    }

    pub fn fit_to_host(&self) {
        let rect = *self.video_rect.lock().expect("rect lock");
        x11::layout(self.container as u64, self.host as u64, rect);
    }

    pub fn break_display_sync(&self) -> Result<(), PlayerError> { Ok(()) }
    pub fn is_picture_in_picture(&self) -> bool { false }
    pub fn enter_picture_in_picture(&self, _window: isize) -> Result<(), PlayerError> { Err(PlayerError::Mpv("Picture-in-picture ainda não disponível no Linux.".into())) }
    pub fn exit_picture_in_picture(&self) -> Result<(), PlayerError> { Ok(()) }
    pub fn set_window_title(&self, _title: &str) {}
    pub fn container_hwnd(&self) -> isize { self.container }
    pub fn property(&self, name: &str) -> Option<String> { self.mpv().get_string(name) }

    pub fn shutdown(&mut self) {
        if self.mpv.is_none() { return; }
        self.stop.store(true, Ordering::SeqCst);
        if let Some(mpv) = &self.mpv { mpv.wakeup(); }
        if let Some(events) = self.events.take() { let _ = events.join(); }
        self.mpv.take();
        x11::destroy(self.container as u64);
    }
}

impl Drop for Player { fn drop(&mut self) { self.shutdown(); } }

fn read_chapters(mpv: &Mpv) -> Vec<Chapter> {
    let count = mpv.get_i64("chapter-list/count").unwrap_or(0).min(200);
    (0..count).filter_map(|i| Some(Chapter { time: mpv.get_f64(&format!("chapter-list/{i}/time"))?, title: mpv.get_string(&format!("chapter-list/{i}/title")).unwrap_or_default() })).collect()
}

fn read_tracks(mpv: &Mpv) -> Vec<Track> {
    let count = mpv.get_i64("track-list/count").unwrap_or(0);
    (0..count).map(|i| {
        let p = |field: &str| mpv.get_string(&format!("track-list/{i}/{field}"));
        let f = |field: &str| mpv.get_flag(&format!("track-list/{i}/{field}")).unwrap_or(false);
        Track {
            id: mpv.get_i64(&format!("track-list/{i}/id")).unwrap_or(-1), kind: p("type").unwrap_or_default(),
            title: p("title"), lang: p("lang"), codec: p("codec"), selected: f("selected"), external: f("external"),
            default: f("default"), forced: f("forced"),
        }
    }).collect()
}

fn error_text(code: i32) -> String {
    match code {
        -13 => "loading failed (network, format or protocol)".into(),
        -14 => "unsupported or unknown format".into(),
        -15 => "nothing to play (no audio or video stream)".into(),
        -16 => "video output initialization failed".into(),
        -17 => "audio output initialization failed".into(),
        other => format!("playback failed (mpv error {other})"),
    }
}

fn event_loop(mpv: Arc<Mpv>, stop: Arc<AtomicBool>, snapshot: Arc<Mutex<PlayerSnapshot>>, sink: SnapshotSink) {
    let mut last_emit = Instant::now() - EMIT_INTERVAL;
    let mut dirty = false;
    let mut sync_read = Instant::now();
    let mut recent: std::collections::VecDeque<String> = std::collections::VecDeque::new();
    while !stop.load(Ordering::SeqCst) {
        let event = unsafe { &*mpv.wait_event(0.25) };
        let mut urgent = false;
        let display_sync = (sync_read.elapsed() >= Duration::from_millis(500)).then(|| { sync_read = Instant::now(); mpv.get_flag("display-sync-active").unwrap_or(false) });
        {
            let mut s = snapshot.lock().expect("snapshot lock");
            if let Some(active) = display_sync.filter(|&active| active != s.display_sync) { s.display_sync = active; dirty = true; }
            match event.event_id {
                EVENT_NONE => {}
                EVENT_SHUTDOWN => break,
                EVENT_LOG_MESSAGE if !event.data.is_null() => {
                    let message = unsafe { &*(event.data as *const MpvEventLogMessage) };
                    let prefix = unsafe { CStr::from_ptr(message.prefix) }.to_string_lossy();
                    let text = unsafe { CStr::from_ptr(message.text) }.to_string_lossy();
                    let line = safe_log_line(&format!("[{prefix}] {}", text.trim()));
                    if recent.back() != Some(&line) { recent.push_back(line); if recent.len() > 16 { recent.pop_front(); } }
                }
                EVENT_START_FILE => { recent.clear(); s.loaded = false; s.ended = false; s.error = None; urgent = true; }
                EVENT_FILE_LOADED | EVENT_VIDEO_RECONFIG | EVENT_PLAYBACK_RESTART => { if event.event_id == EVENT_FILE_LOADED { s.loaded = true; } urgent = true; }
                EVENT_END_FILE if !event.data.is_null() => {
                    let end = unsafe { &*(event.data as *const MpvEventEndFile) };
                    match end.reason {
                        END_FILE_EOF => s.ended = true,
                        END_FILE_ERROR => {
                            let lines: Vec<String> = recent.iter().cloned().collect();
                            s.error = Some(match failure_detail(&lines) { Some(detail) => format!("{} — {detail}", error_text(end.error)), None => error_text(end.error) });
                        }
                        _ => {}
                    }
                    urgent = true;
                }
                EVENT_PROPERTY_CHANGE if !event.data.is_null() => {
                    let prop = unsafe { &*(event.data as *const MpvEventProperty) };
                    let name = unsafe { CStr::from_ptr(prop.name) }.to_string_lossy();
                    let f64v = || (prop.format == FORMAT_DOUBLE && !prop.data.is_null()).then(|| unsafe { *(prop.data as *const f64) });
                    let i64v = || (prop.format == FORMAT_INT64 && !prop.data.is_null()).then(|| unsafe { *(prop.data as *const i64) });
                    let flag = || (prop.format == FORMAT_FLAG && !prop.data.is_null()).then(|| unsafe { *(prop.data as *const i32) } != 0);
                    let string = || (prop.format == FORMAT_STRING && !prop.data.is_null()).then(|| unsafe { CStr::from_ptr(*(prop.data as *const *const std::ffi::c_char)).to_string_lossy().into_owned() });
                    match name.as_ref() {
                        "time-pos" => s.time_pos = f64v().unwrap_or(0.0),
                        "duration" => s.duration = f64v().unwrap_or(0.0),
                        "pause" => { s.paused = flag().unwrap_or(false); urgent = true; }
                        "paused-for-cache" => { s.buffering = flag().unwrap_or(false); urgent = true; }
                        "demuxer-cache-duration" => s.cache_seconds = f64v().unwrap_or(0.0),
                        "volume" => { s.volume = f64v().unwrap_or(0.0); urgent = true; }
                        "mute" => { s.mute = flag().unwrap_or(false); urgent = true; }
                        "speed" => { s.speed = f64v().unwrap_or(1.0); urgent = true; }
                        "sub-speed" => { s.sub_speed = f64v().unwrap_or(1.0); urgent = true; }
                        "sub-delay" => { s.sub_delay_ms = (f64v().unwrap_or(0.0) * 1000.0).round() as i64; urgent = true; }
                        "audio-delay" => { s.audio_delay_ms = (f64v().unwrap_or(0.0) * 1000.0).round() as i64; urgent = true; }
                        "sub-visibility" => { s.sub_visible = flag().unwrap_or(true); urgent = true; }
                        "avsync" => s.av_sync = f64v().unwrap_or(0.0),
                        "hwdec-current" => s.hwdec_current = string(),
                        "video-codec" => s.video_codec = string(),
                        "width" => s.width = i64v().unwrap_or(0),
                        "height" => s.height = i64v().unwrap_or(0),
                        "video-out-params/dw" => s.display_width = i64v().unwrap_or(0),
                        "video-out-params/dh" => s.display_height = i64v().unwrap_or(0),
                        "estimated-vf-fps" => s.fps = f64v().unwrap_or(0.0),
                        "frame-drop-count" => s.dropped_frames = i64v().unwrap_or(0),
                        "decoder-frame-drop-count" => s.decoder_dropped_frames = i64v().unwrap_or(0),
                        "estimated-display-fps" => s.display_fps = f64v().unwrap_or(0.0),
                        "display-fps" => s.display_rate = f64v().unwrap_or(0.0),
                        "vo-delayed-frame-count" => s.delayed_frames = i64v().unwrap_or(0),
                        "aid" => { s.aid = string(); urgent = true; }
                        "sid" => { s.sid = string(); urgent = true; }
                        "track-list" => { s.tracks = read_tracks(&mpv); urgent = true; }
                        "chapter-list" => { s.chapters = read_chapters(&mpv); urgent = true; }
                        "eof-reached" => { if let Some(end) = flag() { urgent |= end != s.ended; s.ended = end; } }
                        _ => {}
                    }
                }
                _ => {}
            }
            if event.event_id != EVENT_NONE { dirty = true; }
            if dirty && (urgent || last_emit.elapsed() >= EMIT_INTERVAL) {
                sink(&s);
                last_emit = Instant::now();
                dirty = false;
            }
        }
    }
}
