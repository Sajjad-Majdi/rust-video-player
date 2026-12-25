pub mod ffi;

use std::collections::HashMap;
use std::env;
use std::ffi::{c_char, c_int, c_void, CStr, CString, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Storage::FileSystem::GetDriveTypeW;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

const DRIVE_REMOTE_TYPE: u32 = 4;
const REPLY_SEEK_MASK: u64 = 0x5EED_0000_0000_0000;
const REPLY_LOAD_MASK: u64 = 0x4C4F_0000_0000_0000;
const REPLY_GEN_MASK: u64 = 0x0000_FFFF_FFFF_FFFF;

use crate::core::command::{clamp_speed, clamp_video_scale, clamp_volume, SeekMode, SubSlot};
use crate::core::paths::{is_audio_path, normalize_path_key};
use crate::core::settings::Settings;
use crate::core::state::{AudioTrack, SubtitleTrack, VideoSize};
use crate::engine::ffi::*;

// Observed property reply_userdata IDs.
const PROP_TIME_POS: u64 = 1;
const PROP_DURATION: u64 = 2;
const PROP_PAUSE: u64 = 3;
const PROP_PAUSED_FOR_CACHE: u64 = 4;
const PROP_VOLUME: u64 = 5;
const PROP_MUTE: u64 = 6;
const PROP_SPEED: u64 = 7;
const PROP_EOF_REACHED: u64 = 8;
const PROP_TRACK_LIST: u64 = 9;
const PROP_VIDEO_WIDTH: u64 = 11;
const PROP_VIDEO_HEIGHT: u64 = 12;
/// Rotation flag of phone videos (90/270 = portrait on screen).
const PROP_VIDEO_ROTATE: u64 = 40;
const PROP_MEDIA_TITLE: u64 = 13;
const PROP_SUB_DELAY: u64 = 14;
const PROP_SUB_DELAY_TOP: u64 = 15;
const PROP_SUB_TEXT: u64 = 16;
const PROP_SUB_TEXT_TOP: u64 = 17;

/// Bottom margin bounds in mpv's 720p virtual subtitle coordinate grid.
const MIN_SUB_MARGIN_Y: i64 = 22;
const MAX_SUB_MARGIN_Y: i64 = 300;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineError {
    DllMissing,
    DllIncompatible,
    InitFailed,
}

impl EngineError {
    /// Short, plain-English error shown to the user (never raw engine or Win32 text).
    pub fn user_message(&self) -> String {
        match self {
            EngineError::DllMissing => {
                "Playback engine (libmpv-2.dll) was not found next to the application.".to_string()
            }
            EngineError::DllIncompatible => {
                "Playback engine (libmpv-2.dll) is incompatible. Please use a libmpv 2.x build."
                    .to_string()
            }
            EngineError::InitFailed => "Could not initialize the playback engine.".to_string(),
        }
    }
}

/// Tightly packed 32-bit BGRX/BGRA frame captured from mpv via `screenshot-raw video`.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct RawVideoFrame {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub data: Vec<u8>,
}

/// High-level events drained on the UI thread from libmpv.
#[derive(Debug, Clone)]
pub enum EngineEvent {
    StartFile,
    FileLoaded,
    FirstFrame,
    EndFile {
        eof: bool,
        replaced: bool,
        error: Option<String>,
    },
    Position(f64),
    Duration(f64),
    Paused(bool),
    Buffering(bool),
    Volume(f64),
    Muted(bool),
    Speed(f64),
    SubDelay(f64),
    SubDelayTop(f64),
    EofReached(bool),
    Tracks {
        audio: Vec<AudioTrack>,
        subtitles: Vec<SubtitleTrack>,
    },
    VideoSize(Option<VideoSize>),
    MediaTitle(String),
    /// The lines on screen now, for the player to draw ("" = none). Simple ASS tags (`{\\i1}`, `\\N`) are still in.
    SubText { slot: SubSlot, text: String },
    Shutdown,
}

struct WakeupContext {
    hwnd: isize,
    msg: u32,
    pending: AtomicBool,
}

unsafe extern "C" fn wakeup_trampoline(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let ctx = &*(ctx as *const WakeupContext);
    // Coalesce bursty wakeups so the Win32 message queue is never flooded.
    if !ctx.pending.swap(true, Ordering::AcqRel) && ctx.hwnd != 0 {
        let hwnd = HWND(ctx.hwnd as *mut c_void);
        let _ = PostMessageW(Some(hwnd), ctx.msg, WPARAM(0), LPARAM(0));
    }
}

/// Safe wrapper over a dynamically loaded `libmpv-2.dll` instance.
/// Safe to construct on a background boot thread and transfer ownership to the UI thread.
#[derive(Debug, Clone, Copy)]
enum PendingSeek {
    Abs(f64, SeekMode),
    Rel(f64, SeekMode),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoadBarrier {
    Stopped,
    WaitingReply(u64),
    WaitingStart,
    Ready,
}

pub struct MpvEngine {
    handle: *mut mpv_handle,
    video_w: Option<u32>,
    video_rotate: i64,
    video_h: Option<u32>,
    last_sub_margin_y: i64,
    last_remote_cache: bool,
    /// Bottom, top: what mpv reports, and whether the player draws it (else mpv does).
    sub_text: [String; 2],
    sub_plain: [bool; 2],
    applied: Settings,
    fit_mode: VideoFitMode,
    video_zoom: f64,
    video_scale_x: f64,
    video_scale_y: f64,
    applied_zoom: f64,
    /// keepaspect, panscan, video-unscaled as mpv has them.
    applied_props: (bool, f64, &'static str),
    /// Shape of the window.
    view: f64,
    /// "Stretch" with a size changed by hand.
    stretch_free: bool,
    applied_scale_x: f64,
    applied_scale_y: f64,
    ambient_wanted: bool,
    ambient_active: bool,
    ambient_shader_path: Option<PathBuf>,
    /// The video output was opened before the first file; let it go again with the last one.
    vo_preopened: bool,
    /// True while playing an audio file (`vid=no`; embedded cover art is never shown as video).
    music_mode: bool,
    /// True when `loop-file=inf` is active for gapless single-track repeat.
    loop_file: bool,
    seek_in_flight: bool,
    pending_seek: Option<PendingSeek>,
    seek_gen: u64,
    load_gen: u64,
    load_barrier: LoadBarrier,
    /// Maps normalized transcoded cache paths back to the user's original subtitle path.
    external_sub_origins: HashMap<String, String>,
    /// Maps normalized original subtitle paths to their active UTF-8 transcoded cache paths.
    external_sub_caches: HashMap<String, PathBuf>,
    // Field drop order matters: `handle` is torn down first in `Drop::drop`,
    // then `wakeup_ctx` drops, and `api` (`FreeLibrary`) drops last.
    wakeup_ctx: Box<WakeupContext>,
    api: MpvApi,
}

// libmpv handles are thread-safe and WakeupContext lives behind a stable Box pointer.
unsafe impl Send for MpvEngine {}

impl MpvEngine {
    pub fn new(
        video_hwnd: isize,
        settings: &Settings,
        wakeup_hwnd: isize,
        wakeup_msg: u32,
    ) -> Result<Self, EngineError> {
        Self::new_with_options(
            None,
            video_hwnd,
            settings,
            wakeup_hwnd,
            wakeup_msg,
            None,
            false,
        )
    }

    pub fn new_with_options(
        preloaded_api: Option<Result<MpvApi, LoadError>>,
        video_hwnd: isize,
        settings: &Settings,
        wakeup_hwnd: isize,
        wakeup_msg: u32,
        shader_cache: Option<&Path>,
        preopen_vo: bool,
    ) -> Result<Self, EngineError> {
        let api_res = preloaded_api.unwrap_or_else(MpvApi::load_default);
        let api = api_res.map_err(|e| match e {
            LoadError::NotFound => EngineError::DllMissing,
            LoadError::MissingSymbol(_) | LoadError::UnsupportedApiVersion { .. } => {
                EngineError::DllIncompatible
            }
        })?;

        let handle = unsafe { (api.mpv_create)() };
        if handle.is_null() {
            return Err(EngineError::InitFailed);
        }

        let wakeup_ctx = Box::new(WakeupContext {
            hwnd: wakeup_hwnd,
            msg: wakeup_msg,
            pending: AtomicBool::new(false),
        });

        let ambient_shader_path = write_ambient_shader(shader_cache);
        let fit_mode = VideoFitMode::from_setting(&settings.video_fit);
        let ambient_wanted = settings.ambient_bars;
        let ambient_active = ambient_wanted && fit_mode == VideoFitMode::Fit && ambient_shader_path.is_some();

        let mut engine = Self {
            handle,
            video_w: None,
            video_rotate: 0,
            video_h: None,
            last_sub_margin_y: MIN_SUB_MARGIN_Y,
            last_remote_cache: false,
            sub_text: Default::default(),
            sub_plain: [true; 2],
            applied: settings.clone(),
            fit_mode,
            video_zoom: 1.0,
            video_scale_x: 1.0,
            video_scale_y: 1.0,
            applied_zoom: 0.0,
            applied_props: if ambient_active { (false, 0.0, "no") } else { fit_mode.mpv_props() },
            view: 16.0 / 9.0,
            stretch_free: false,
            applied_scale_x: 1.0,
            applied_scale_y: 1.0,
            ambient_wanted,
            ambient_active,
            ambient_shader_path,
            vo_preopened: preopen_vo,
            music_mode: false,
            loop_file: false,
            seek_in_flight: false,
            pending_seek: None,
            seek_gen: 0,
            load_gen: 0,
            load_barrier: LoadBarrier::Stopped,
            external_sub_origins: HashMap::new(),
            external_sub_caches: HashMap::new(),
            wakeup_ctx,
            api,
        };

        let wid_str = video_hwnd.to_string();
        let hwdec = if settings.hardware_decode {
            "auto-safe"
        } else {
            "no"
        };
        let sub_font = resolve_subtitle_font(&settings.subtitle_font);
        let sub_size = settings.subtitle_size.to_string();
        let vol = format!("{:.0}", clamp_volume(settings.volume));
        let mute = if settings.muted { "yes" } else { "no" };
        let force_win = if preopen_vo { "immediate" } else { "no" };
        let (keepaspect, panscan, video_unscaled) = if engine.ambient_active {
            (false, 0.0, "no")
        } else {
            engine.fit_mode.mpv_props()
        };
        let keepaspect_str = if keepaspect { "yes" } else { "no" };
        let panscan_str = if panscan > 0.5 { "1" } else { "0" };

        let init_options: &[(&str, &str)] = &[
            ("wid", &wid_str),
            ("vo", "gpu"),
            ("gpu-api", "d3d11"),
            ("gpu-context", "d3d11"),
            ("icc-profile-auto", "no"),
            ("d3d11-exclusive-fs", "no"),
            ("hwdec", hwdec),
            ("keepaspect", keepaspect_str),
            ("panscan", panscan_str),
            ("video-unscaled", video_unscaled),
            ("keep-open", "yes"),
            ("idle", "yes"),
            ("config", "no"),
            ("load-scripts", "no"),
            ("load-stats-overlay", "no"),
            ("load-console", "no"),
            ("load-auto-profiles", "no"),
            ("load-select", "no"),
            ("load-positioning", "no"),
            ("load-commands", "no"),
            ("audio-file-auto", "no"),
            ("audio-display", "no"),
            ("cover-art-auto", "no"),
            ("autoload-files", "no"),
            ("ytdl", "no"),
            // A file never makes mpv open other files or addresses (playlists, references).
            ("access-references", "no"),
            ("osc", "no"),
            ("osd-level", "0"),
            ("osd-bar", "no"),
            ("input-default-bindings", "no"),
            ("input-vo-keyboard", "no"),
            ("input-cursor", "no"),
            ("cursor-autohide", "no"),
            ("force-window", force_win),
            ("sub-auto", "no"),
            ("sub-codepage", "utf8:cp1256"),
            ("sub-ass", "yes"),
            // Plain text subtitles are drawn by the player; `sync_sub_owner` turns this on for the others.
            ("sub-visibility", "no"),
            ("secondary-sub-visibility", "no"),
            ("sub-font", &sub_font),
            ("sub-font-size", &sub_size),
            ("sub-margin-y", "22"),
            ("sub-use-margins", "yes"),
            ("secondary-sid", "no"),
            ("secondary-sub-pos", "0"),
            ("secondary-sub-scale", "1.0"),
            ("secondary-sub-ass-override", "strip"),
            ("screenshot-format", "png"),
            ("volume-max", "200"),
            ("volume", &vol),
            ("mute", mute),
            ("audio-client-name", "RPlayer"),
        ];

        for &(k, v) in init_options {
            let _ = engine.set_option_str(k, v);
        }

        // Allow silent/automated test runs to override the audio output driver (e.g. `RVP_AO=null`).
        if let Ok(ao) = env::var("RVP_AO") {
            let ao = ao.trim();
            if !ao.is_empty() {
                let _ = engine.set_option_str("ao", ao);
            }
        }

        // Persist compiled D3D11 shaders in <data_dir>/shader_cache so subsequent opens skip
        // ~180 ms of shaderc compilation. A read-only or broken dir is ignored and never fails playback.
        if let Some(dir) = shader_cache {
            if std::fs::create_dir_all(dir).is_ok() {
                let dir_str = dir.to_string_lossy();
                let _ = engine.set_option_str("gpu-shader-cache", "yes");
                let _ = engine.set_option_str("gpu-shader-cache-dir", &dir_str);
            }
        }
        if engine.ambient_active {
            if let Some(ref p) = engine.ambient_shader_path {
                let s = p.to_string_lossy().into_owned();
                let _ = engine.set_option_str("glsl-shaders", &s);
            }
        }

        if let Some(fonts_dir) = bundled_fonts_dir() {
            let dir_str = fonts_dir.to_string_lossy();
            let _ = engine.set_option_str("sub-fonts-dir", &dir_str);
        }

        if !settings.preferred_sub_langs.is_empty() {
            let langs = settings.preferred_sub_langs.join(",");
            let _ = engine.set_option_str("slang", &langs);
        }
        if !settings.preferred_audio_langs.is_empty() {
            let langs = settings.preferred_audio_langs.join(",");
            let _ = engine.set_option_str("alang", &langs);
        }

        let rc = unsafe { (engine.api.mpv_initialize)(engine.handle) };
        if rc < 0 {
            return Err(EngineError::InitFailed);
        }

        engine.observe_property(PROP_TIME_POS, "time-pos", MPV_FORMAT_DOUBLE);
        engine.observe_property(PROP_DURATION, "duration", MPV_FORMAT_DOUBLE);
        engine.observe_property(PROP_PAUSE, "pause", MPV_FORMAT_FLAG);
        engine.observe_property(PROP_PAUSED_FOR_CACHE, "paused-for-cache", MPV_FORMAT_FLAG);
        engine.observe_property(PROP_VOLUME, "volume", MPV_FORMAT_DOUBLE);
        engine.observe_property(PROP_MUTE, "mute", MPV_FORMAT_FLAG);
        engine.observe_property(PROP_SPEED, "speed", MPV_FORMAT_DOUBLE);
        engine.observe_property(PROP_EOF_REACHED, "eof-reached", MPV_FORMAT_FLAG);
        engine.observe_property(PROP_TRACK_LIST, "track-list", MPV_FORMAT_NODE);
        engine.observe_property(PROP_VIDEO_WIDTH, "video-params/dw", MPV_FORMAT_INT64);
        engine.observe_property(PROP_VIDEO_HEIGHT, "video-params/dh", MPV_FORMAT_INT64);
        engine.observe_property(PROP_VIDEO_ROTATE, "video-params/rotate", MPV_FORMAT_INT64);
        engine.observe_property(PROP_MEDIA_TITLE, "media-title", MPV_FORMAT_STRING);
        engine.observe_property(PROP_SUB_DELAY, "sub-delay", MPV_FORMAT_DOUBLE);
        engine.observe_property(PROP_SUB_TEXT, "sub-text/ass", MPV_FORMAT_STRING);
        engine.observe_property(PROP_SUB_TEXT_TOP, "secondary-sub-text/ass", MPV_FORMAT_STRING);
        engine.observe_property(
            PROP_SUB_DELAY_TOP,
            "secondary-sub-delay",
            MPV_FORMAT_DOUBLE,
        );

        let ctx_ptr = (&*engine.wakeup_ctx as *const WakeupContext) as *mut c_void;
        unsafe {
            (engine.api.mpv_set_wakeup_callback)(engine.handle, Some(wakeup_trampoline), ctx_ptr);
        }

        Ok(engine)
    }

    #[allow(dead_code)]
    pub fn loaded_dll_path(&self) -> &str {
        self.api.loaded_from()
    }

    /// Open a local media file, optionally starting at `start_seconds` (resume).
    pub fn open_file(
        &mut self,
        path: &Path,
        start_seconds: Option<f64>,
        start_paused: bool,
    ) -> Result<(), String> {
        if !is_network_path(path) && is_playlist_file(path) {
            self.stop();
            return Err("This file is a playlist, not a video".to_string());
        }
        self.external_sub_origins.clear();
        self.external_sub_caches.clear();
        self.video_w = None;
        self.video_h = None;
        self.video_rotate = 0;
        self.seek_in_flight = false;
        self.pending_seek = None;
        self.seek_gen = self.seek_gen.wrapping_add(1);
        self.load_gen = self.load_gen.wrapping_add(1);
        self.load_barrier = LoadBarrier::WaitingReply(self.load_gen & REPLY_GEN_MASK);

        let is_music = is_audio_path(path);
        if is_music != self.music_mode {
            self.music_mode = is_music;
            let _ = self.set_property_str_async("vid", if is_music { "no" } else { "auto" });
        }

        let remote = is_network_path(path);
        if remote != self.last_remote_cache {
            self.last_remote_cache = remote;
            if remote {
                let _ = self.set_property_str_async("cache", "yes");
                let _ = self.set_property_double_async("demuxer-readahead-secs", 10.0);
            } else {
                let _ = self.set_property_str_async("cache", "auto");
                let _ = self.set_property_double_async("demuxer-readahead-secs", 1.0);
            }
        }

        let _ = self.set_property_str_async("secondary-sid", "no");
        let _ = self.set_property_double_async("sub-delay", 0.0);
        let _ = self.set_property_double_async("secondary-sub-delay", 0.0);

        // Use the `start` property instead of loadfile's 3rd/4th options arg so this works
        // identically across all libmpv 2.x versions (0.35 through 0.42+).
        if let Some(pos) = start_seconds.filter(|p| p.is_finite() && *p > 0.0) {
            let _ = self.set_property_str_async("start", &format!("{pos:.3}"));
        } else {
            let _ = self.set_property_str_async("start", "none");
        }

        self.set_paused(start_paused);

        let path_str = path.to_string_lossy();
        let reply_id = REPLY_LOAD_MASK | (self.load_gen & REPLY_GEN_MASK);
        self.command_async(reply_id, &["loadfile", &path_str, "replace"])
            .map_err(map_mpv_error)
    }

    /// Stop playback and return to idle state (used by `Command::CloseVideo`).
    pub fn stop(&mut self) {
        self.external_sub_origins.clear();
        self.external_sub_caches.clear();
        self.video_w = None;
        self.video_h = None;
        self.video_rotate = 0;
        self.seek_in_flight = false;
        self.pending_seek = None;
        self.seek_gen = self.seek_gen.wrapping_add(1);
        self.load_barrier = LoadBarrier::Stopped;
        self.set_loop_file(false);
        if self.music_mode {
            self.music_mode = false;
            let _ = self.set_property_str_async("vid", "auto");
        }
        let _ = self.set_property_str_async("start", "none");
        let _ = self.set_property_str_async("secondary-sid", "no");
        let _ = self.set_property_double_async("sub-delay", 0.0);
        let _ = self.set_property_double_async("secondary-sub-delay", 0.0);
        let _ = self.command_async(0, &["stop"]);
    }

    pub fn set_paused(&mut self, paused: bool) {
        let _ = self.set_property_flag_async("pause", paused);
    }

    /// Enable or disable gapless single-file looping (`loop-file=inf` vs `no`).
    pub fn set_loop_file(&mut self, loop_one: bool) {
        if self.loop_file == loop_one {
            return;
        }
        self.loop_file = loop_one;
        let _ = self.set_property_str_async("loop-file", if loop_one { "inf" } else { "no" });
    }

    pub fn seek_abs(&mut self, seconds: f64, mode: SeekMode) {
        if !seconds.is_finite() {
            return;
        }
        let sec = seconds.max(0.0);
        if self.seek_in_flight {
            // Coalesce while mpv is still executing the previous seek: keep only the newest target.
            self.pending_seek = Some(PendingSeek::Abs(sec, mode));
            return;
        }
        self.send_seek_async(PendingSeek::Abs(sec, mode));
    }

    pub fn seek_rel(&mut self, seconds: f64, mode: SeekMode) {
        if !seconds.is_finite() {
            return;
        }
        if self.seek_in_flight {
            self.pending_seek = Some(match self.pending_seek {
                Some(PendingSeek::Abs(sec, _)) => PendingSeek::Abs((sec + seconds).max(0.0), mode),
                Some(PendingSeek::Rel(acc, _)) => PendingSeek::Rel(acc + seconds, mode),
                None => PendingSeek::Rel(seconds, mode),
            });
            return;
        }
        self.send_seek_async(PendingSeek::Rel(seconds, mode));
    }

    fn send_seek_async(&mut self, seek: PendingSeek) {
        let (target, flags) = match seek {
            PendingSeek::Abs(sec, mode) => (
                format!("{sec:.3}"),
                match mode {
                    SeekMode::Exact => "absolute+exact",
                    SeekMode::Keyframe => "absolute+keyframes",
                },
            ),
            PendingSeek::Rel(delta, mode) => (
                format!("{delta:.3}"),
                match mode {
                    SeekMode::Exact => "relative+exact",
                    SeekMode::Keyframe => "relative+keyframes",
                },
            ),
        };
        self.seek_gen = self.seek_gen.wrapping_add(1);
        let reply_id = REPLY_SEEK_MASK | (self.seek_gen & REPLY_GEN_MASK);
        if self.command_async(reply_id, &["seek", &target, flags]).is_ok() {
            self.seek_in_flight = true;
        }
    }

    pub fn frame_step(&mut self, forward: bool) {
        let cmd = if forward {
            "frame-step"
        } else {
            "frame-back-step"
        };
        let _ = self.command_async(0, &[cmd]);
    }

    pub fn set_volume(&mut self, volume: f64) {
        let _ = self.set_property_double_async("volume", clamp_volume(volume));
    }

    pub fn set_muted(&mut self, muted: bool) {
        let _ = self.set_property_flag_async("mute", muted);
    }

    pub fn set_speed(&mut self, speed: f64) {
        let _ = self.set_property_double_async("speed", clamp_speed(speed));
    }

    #[allow(dead_code)]
    pub fn set_sub_delay(&mut self, seconds: f64) {
        self.set_sub_delay_in(SubSlot::Bottom, seconds);
    }

    pub fn set_sub_delay_in(&mut self, slot: SubSlot, seconds: f64) {
        if !seconds.is_finite() {
            return;
        }
        let clamped = seconds.clamp(-600.0, 600.0);
        let prop = match slot {
            SubSlot::Bottom => "sub-delay",
            SubSlot::Top => "secondary-sub-delay",
        };
        let _ = self.set_property_double_async(prop, clamped);
    }

    #[allow(dead_code)]
    pub fn select_subtitle(&mut self, id: Option<i64>) {
        self.select_subtitle_in(SubSlot::Bottom, id);
    }

    /// Select a subtitle track for `slot`. If the track is already shown in the other slot,
    /// clear the other slot first so the same track is never in both slots.
    pub fn select_subtitle_in(&mut self, slot: SubSlot, id: Option<i64>) {
        let (target_prop, other_prop) = match slot {
            SubSlot::Bottom => ("sid", "secondary-sid"),
            SubSlot::Top => ("secondary-sid", "sid"),
        };
        match id {
            Some(track_id) => {
                if self.get_property_i64(other_prop) == Some(track_id) {
                    let _ = self.set_property_str_async(other_prop, "no");
                }
                let _ = self.set_property_str_async(target_prop, &track_id.to_string());
            }
            None => {
                let _ = self.set_property_str_async(target_prop, "no");
            }
        }
    }

    /// Swap bottom and top subtitle tracks and their delays without colliding on track IDs.
    pub fn swap_subtitles(
        &mut self,
        bottom_id: Option<i64>,
        top_id: Option<i64>,
        bottom_delay: f64,
        top_delay: f64,
    ) {
        let _ = self.set_property_str_async("sid", "no");
        let _ = self.set_property_str_async("secondary-sid", "no");
        if let Some(id) = top_id {
            let _ = self.set_property_str_async("sid", &id.to_string());
        }
        if let Some(id) = bottom_id {
            let _ = self.set_property_str_async("secondary-sid", &id.to_string());
        }
        self.set_sub_delay_in(SubSlot::Bottom, top_delay);
        self.set_sub_delay_in(SubSlot::Top, bottom_delay);
    }

    pub fn remove_subtitle(&mut self, id: i64) -> Result<(), String> {
        self.command(&["sub-remove", &id.to_string()])
            .map_err(map_mpv_error)
    }

    /// Remove any tracked UTF-8 cache copy for `original_path` and delete it on disk.
    pub fn invalidate_external_cache(&mut self, original_path: &Path) {
        let orig_key = normalize_path_key(original_path);
        if let Some(cache_path) = self.external_sub_caches.remove(&orig_key) {
            let cache_key = normalize_path_key(&cache_path);
            self.external_sub_origins.remove(&cache_key);
            if cache_key != orig_key {
                let _ = std::fs::remove_file(&cache_path);
            }
        }
    }

    pub fn select_audio(&mut self, id: i64) {
        let _ = self.set_property_str_async("aid", &id.to_string());
    }

    /// Attach an external subtitle file (`load_path` may be a UTF-8 transcoded cache copy while
    /// `original_path` is the user's real file path shown in `PlayerState`).
    pub fn add_external_subtitle(
        &mut self,
        load_path: &Path,
        original_path: &Path,
        title: Option<&str>,
        lang: Option<&str>,
        select: bool,
    ) -> Result<(), String> {
        self.add_external_subtitle_in(SubSlot::Bottom, load_path, original_path, title, lang, select)
    }

    /// Attach an external subtitle file and optionally select it in `slot`.
    pub fn add_external_subtitle_in(
        &mut self,
        slot: SubSlot,
        load_path: &Path,
        original_path: &Path,
        title: Option<&str>,
        lang: Option<&str>,
        select: bool,
    ) -> Result<(), String> {
        let load_key = normalize_path_key(load_path);
        let orig_key = normalize_path_key(original_path);
        self.external_sub_origins
            .insert(load_key.clone(), original_path.to_string_lossy().into_owned());
        if load_key != orig_key {
            self.external_sub_caches
                .insert(orig_key, load_path.to_path_buf());
        }

        let prev_bottom = if slot == SubSlot::Top {
            self.get_property_i64("sid")
        } else {
            None
        };

        let load_str = load_path.to_string_lossy();
        let flags = match (slot, select) {
            (SubSlot::Bottom, true) => "select",
            (SubSlot::Bottom, false) => "auto",
            (SubSlot::Top, _) => "cached",
        };

        let rc = match (title, lang) {
            (Some(t), Some(l)) => self.command(&["sub-add", &load_str, flags, t, l]),
            (Some(t), None) => self.command(&["sub-add", &load_str, flags, t]),
            (None, Some(l)) => {
                let fallback_title = original_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("External");
                self.command(&["sub-add", &load_str, flags, fallback_title, l])
            }
            (None, None) => self.command(&["sub-add", &load_str, flags]),
        };
        rc.map_err(map_mpv_error)?;

        if slot == SubSlot::Top && select {
            if let Some(new_id) = self.find_sub_track_id_by_load_key(&load_key) {
                // If `sid` was "auto", mpv may have auto-selected the new track on Bottom.
                if self.get_property_i64("sid") == Some(new_id) {
                    match prev_bottom {
                        Some(old_id) => {
                            let _ = self.set_property_str("sid", &old_id.to_string());
                        }
                        None => {
                            let _ = self.set_property_str("sid", "no");
                        }
                    }
                }
                let _ = self.set_property_str("secondary-sid", &new_id.to_string());
            }
        }
        Ok(())
    }

    pub fn set_video_transform(&mut self, zoom: f64, scale_x: f64, scale_y: f64) {
        let z = clamp_video_scale(zoom);
        let sx = clamp_video_scale(scale_x);
        let sy = clamp_video_scale(scale_y);
        self.video_zoom = z;
        self.video_scale_x = sx;
        self.video_scale_y = sy;
        let mode = self.fit_mode;
        let ambient = self.ambient_wanted;
        self.apply_video_presentation(mode, ambient);
    }

    /// Shape of the window (width / height).
    pub fn set_view(&mut self, width_px: u32, height_px: u32) {
        self.view = width_px.max(1) as f64 / height_px.max(1) as f64;
        if self.stretch_free {
            self.send_scales();
        }
    }

    /// Size, width and height to mpv, as far as they changed.
    fn send_scales(&mut self) {
        let mut changed = Vec::new();
        let (bx, by) = match self.combined_video_size() {
            Some(v) if self.stretch_free => stretch_base(v.width as f64 / v.height.max(1) as f64, self.view),
            _ => (1.0, 1.0),
        };
        // The size is one property, so no frame can show the new width with the old height.
        for (prop, v, at) in [
            ("video-zoom", self.video_zoom.log2(), &mut self.applied_zoom),
            ("video-scale-x", self.video_scale_x * bx, &mut self.applied_scale_x),
            ("video-scale-y", self.video_scale_y * by, &mut self.applied_scale_y),
        ] {
            if (v - *at).abs() >= 5e-5 {
                *at = v;
                changed.push((prop, v));
            }
        }
        for (prop, v) in changed {
            let _ = self.set_property_double_async(prop, v);
        }
    }

    fn has_custom_scale(&self) -> bool {
        (self.video_zoom - 1.0).abs() >= 0.005
            || (self.video_scale_x - 1.0).abs() >= 0.005
            || (self.video_scale_y - 1.0).abs() >= 0.005
    }

    fn apply_video_presentation(&mut self, mode: VideoFitMode, ambient_wanted: bool) {
        let rotated = self.video_rotate.rem_euclid(180) == 90;
        let want_ambient = ambient_wanted
            && mode == VideoFitMode::Fit
            && !rotated
            && !self.has_custom_scale()
            && self.ambient_shader_path.is_some();

        // mpv knows no size while it stretches (keepaspect off). With a size of our own the stretching is part of the
        // scales, and these are set while mpv does not use them, so the switch is not seen.
        let free = mode == VideoFitMode::Stretch && [self.video_zoom, self.video_scale_x, self.video_scale_y].iter().any(|v| (v - 1.0).abs() > 1e-4);
        let left_free = self.stretch_free && !free;
        self.stretch_free = free;
        if !left_free {
            self.send_scales();
        }
        let old_props = self.applied_props;
        let new_props = if want_ambient {
            (false, 0.0, "no")
        } else if free {
            (true, 0.0, "no")
        } else {
            mode.mpv_props()
        };
        if self.fit_mode == mode && self.ambient_wanted == ambient_wanted && self.ambient_active == want_ambient && old_props == new_props {
            return;
        }
        self.applied_props = new_props;
        let (old_ka, old_ps, old_unscaled) = old_props;
        let (new_ka, new_ps, new_unscaled) = new_props;

        // Order shader + keepaspect updates so mpv never renders an intermediate stretched frame:
        // - Turning ambient ON: load the shader BEFORE turning keepaspect off (while keepaspect=yes the shader is a no-op).
        // - Turning ambient OFF: restore keepaspect/panscan/unscaled FIRST, then clear the shader.
        if want_ambient && !self.ambient_active {
            if let Some(ref p) = self.ambient_shader_path {
                let s = p.to_string_lossy().into_owned();
                let _ = self.set_property_str_async("glsl-shaders", &s);
            }
        }

        if old_ka && !new_ka {
            let _ = self.set_property_flag_async("keepaspect", false);
            if new_ps != old_ps {
                let _ = self.set_property_double_async("panscan", new_ps);
            }
            if new_unscaled != old_unscaled {
                let _ = self.set_property_str_async("video-unscaled", new_unscaled);
            }
        } else {
            if new_ps != old_ps {
                let _ = self.set_property_double_async("panscan", new_ps);
            }
            if new_unscaled != old_unscaled {
                let _ = self.set_property_str_async("video-unscaled", new_unscaled);
            }
            if new_ka != old_ka {
                let _ = self.set_property_flag_async("keepaspect", new_ka);
            }
        }

        if !want_ambient && self.ambient_active {
            let _ = self.set_property_str_async("glsl-shaders", "");
        }

        self.fit_mode = mode;
        self.ambient_wanted = ambient_wanted;
        self.ambient_active = want_ambient;
        if left_free {
            self.send_scales();
        }
    }

    /// Keep subtitles above the UI control bar by updating `sub-margin-y`.
    pub fn set_sub_margin(&mut self, margin_px: u32, window_height_px: u32) {
        let margin_y = compute_sub_margin_y(margin_px, window_height_px);
        if margin_y == self.last_sub_margin_y {
            return;
        }
        self.last_sub_margin_y = margin_y;
        let _ = self.set_property_str_async("sub-margin-y", &margin_y.to_string());
    }

    /// Apply live-configurable settings without recreating the engine.
    pub fn apply_settings(&mut self, settings: &Settings) {
        let hwdec = if settings.hardware_decode {
            "auto-safe"
        } else {
            "no"
        };
        // Only what changed: a slider sends many settings a second, and some of these restart parts of mpv.
        let old = std::mem::replace(&mut self.applied, settings.clone());
        if old.hardware_decode != settings.hardware_decode {
            let _ = self.set_property_str_async("hwdec", hwdec);
        }
        if old.subtitle_font != settings.subtitle_font {
            let font = resolve_subtitle_font(&settings.subtitle_font);
            let _ = self.set_property_str_async("sub-font", &font);
        }
        if old.subtitle_size != settings.subtitle_size {
            let _ = self.set_property_str_async("sub-font-size", &settings.subtitle_size.to_string());
        }
        if old.preferred_sub_langs != settings.preferred_sub_langs {
            let _ = self.set_property_str_async("slang", &settings.preferred_sub_langs.join(","));
        }
        if old.preferred_audio_langs != settings.preferred_audio_langs {
            let _ = self.set_property_str_async("alang", &settings.preferred_audio_langs.join(","));
        }
        if old.muted != settings.muted {
            self.set_muted(settings.muted);
        }
        if old.video_fit != settings.video_fit || old.ambient_bars != settings.ambient_bars {
            self.apply_video_presentation(
                VideoFitMode::from_setting(&settings.video_fit),
                settings.ambient_bars,
            );
        }
    }

    /// Capture the current raw video frame (no subtitles or OSD) via `screenshot-raw video`.
    /// Returns `None` when idle, in music mode, unsupported format, or if mpv fails.
    #[allow(dead_code)]
    pub fn screenshot_raw(&self) -> Option<RawVideoFrame> {
        if self.handle.is_null() || self.music_mode || self.load_barrier != LoadBarrier::Ready {
            return None;
        }
        let mut arg_nodes = [
            mpv_node {
                u: mpv_node_u {
                    string: b"screenshot-raw\0".as_ptr() as *mut c_char,
                },
                format: MPV_FORMAT_STRING,
            },
            mpv_node {
                u: mpv_node_u {
                    string: b"video\0".as_ptr() as *mut c_char,
                },
                format: MPV_FORMAT_STRING,
            },
        ];
        let mut list = mpv_node_list {
            num: arg_nodes.len() as c_int,
            values: arg_nodes.as_mut_ptr(),
            keys: ptr::null_mut(),
        };
        let mut args = mpv_node {
            u: mpv_node_u { list: &mut list },
            format: MPV_FORMAT_NODE_ARRAY,
        };
        let mut result = mpv_node {
            u: mpv_node_u { int64: 0 },
            format: MPV_FORMAT_NONE,
        };
        let rc = unsafe { (self.api.mpv_command_node)(self.handle, &mut args, &mut result) };
        let frame = if rc >= 0 {
            unsafe { parse_screenshot_raw_node(&result) }
        } else {
            None
        };
        if result.format != MPV_FORMAT_NONE {
            unsafe { (self.api.mpv_free_node_contents)(&mut result) };
        }
        frame
    }

    /// Save the current rendered video frame (including active subtitles) to a PNG file.
    pub fn screenshot(&mut self, out_path: &Path, whole_window: bool) -> Result<(), String> {
        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        let path_str = out_path.to_string_lossy();
        self.command(&["screenshot-to-file", &path_str, if whole_window { "window" } else { "subtitles" }])
            .map_err(|_| "Could not save screenshot.".to_string())
    }

    /// Drain all currently queued libmpv events without blocking.
    pub fn poll_events(&mut self) -> Vec<EngineEvent> {
        self.wakeup_ctx.pending.store(false, Ordering::Release);

        let mut out = Vec::new();
        loop {
            let ev_ptr = unsafe { (self.api.mpv_wait_event)(self.handle, 0.0) };
            if ev_ptr.is_null() {
                break;
            }
            let ev = unsafe { &*ev_ptr };
            match ev.event_id {
                MPV_EVENT_NONE => break,
                MPV_EVENT_SHUTDOWN => {
                    out.push(EngineEvent::Shutdown);
                    break;
                }
                MPV_EVENT_START_FILE => {
                    match self.load_barrier {
                        LoadBarrier::WaitingStart => {
                            self.load_barrier = LoadBarrier::Ready;
                            out.push(EngineEvent::StartFile);
                        }
                        LoadBarrier::Ready => {
                            out.push(EngineEvent::StartFile);
                        }
                        LoadBarrier::WaitingReply(_) | LoadBarrier::Stopped => {}
                    }
                }
                MPV_EVENT_FILE_LOADED => {
                    if self.load_barrier == LoadBarrier::Ready {
                        if std::mem::take(&mut self.vo_preopened) {
                            let _ = self.set_property_str_async("force-window", "no");
                        }
                        out.push(EngineEvent::FileLoaded);
                    }
                }
                MPV_EVENT_PLAYBACK_RESTART => {
                    if self.load_barrier == LoadBarrier::Ready {
                        out.push(EngineEvent::FirstFrame);
                    }
                }
                MPV_EVENT_COMMAND_REPLY => {
                    if (ev.reply_userdata & !REPLY_GEN_MASK) == REPLY_SEEK_MASK {
                        let gen = ev.reply_userdata & REPLY_GEN_MASK;
                        if gen == (self.seek_gen & REPLY_GEN_MASK) {
                            if let Some(next) = self.pending_seek.take() {
                                self.send_seek_async(next);
                            } else {
                                self.seek_in_flight = false;
                                if self.load_barrier == LoadBarrier::Ready {
                                    if let Some(pos) = self.get_property_double("time-pos") {
                                        out.push(EngineEvent::Position(pos));
                                    }
                                }
                            }
                        }
                    } else if (ev.reply_userdata & !REPLY_GEN_MASK) == REPLY_LOAD_MASK {
                        let gen = ev.reply_userdata & REPLY_GEN_MASK;
                        if self.load_barrier == LoadBarrier::WaitingReply(gen) {
                            if ev.error < 0 {
                                self.load_barrier = LoadBarrier::Stopped;
                                out.push(EngineEvent::EndFile {
                                    eof: false,
                                    replaced: false,
                                    error: Some(map_mpv_error(ev.error)),
                                });
                            } else {
                                self.load_barrier = LoadBarrier::WaitingStart;
                            }
                        }
                    }
                }
                MPV_EVENT_END_FILE => {
                    if self.load_barrier != LoadBarrier::Ready {
                        continue;
                    }
                    if !ev.data.is_null() {
                        let end = unsafe { &*(ev.data as *const mpv_event_end_file) };
                        let eof = end.reason == MPV_END_FILE_REASON_EOF;
                        let replaced = end.reason == MPV_END_FILE_REASON_STOP;
                        let error = if end.reason == MPV_END_FILE_REASON_ERROR {
                            Some(map_mpv_error(end.error))
                        } else {
                            None
                        };
                        out.push(EngineEvent::EndFile {
                            eof,
                            replaced,
                            error,
                        });
                    } else {
                        out.push(EngineEvent::EndFile {
                            eof: false,
                            replaced: false,
                            error: None,
                        });
                    }
                }
                MPV_EVENT_PROPERTY_CHANGE => {
                    let parsed = self.handle_property_event(ev);
                    if let Some(EngineEvent::Tracks { subtitles, .. }) = &parsed {
                        self.sync_sub_owner(subtitles, &mut out);
                    }
                    out.extend(parsed);
                }
                _ => {}
            }
        }
        out
    }

    fn handle_property_event(&mut self, ev: &mpv_event) -> Option<EngineEvent> {
        if ev.data.is_null() {
            return None;
        }
        let prop = unsafe { &*(ev.data as *const mpv_event_property) };

        let file_ready = self.load_barrier == LoadBarrier::Ready;
        match ev.reply_userdata {
            PROP_TIME_POS => {
                if !file_ready || self.seek_in_flight {
                    None
                } else {
                    read_prop_double(prop).map(EngineEvent::Position)
                }
            }
            PROP_DURATION => file_ready
                .then(|| read_prop_double(prop).map(EngineEvent::Duration))
                .flatten(),
            PROP_PAUSE => read_prop_flag(prop).map(EngineEvent::Paused),
            PROP_PAUSED_FOR_CACHE => file_ready
                .then(|| read_prop_flag(prop).map(EngineEvent::Buffering))
                .flatten(),
            PROP_VOLUME => read_prop_double(prop).map(|v| EngineEvent::Volume(clamp_volume(v))),
            PROP_MUTE => read_prop_flag(prop).map(EngineEvent::Muted),
            PROP_SPEED => read_prop_double(prop).map(|s| EngineEvent::Speed(clamp_speed(s))),
            PROP_SUB_DELAY => file_ready
                .then(|| read_prop_double(prop).map(EngineEvent::SubDelay))
                .flatten(),
            PROP_SUB_DELAY_TOP => file_ready
                .then(|| read_prop_double(prop).map(EngineEvent::SubDelayTop))
                .flatten(),
            PROP_SUB_TEXT | PROP_SUB_TEXT_TOP => {
                if !file_ready {
                    return None;
                }
                let slot = if ev.reply_userdata == PROP_SUB_TEXT { SubSlot::Bottom } else { SubSlot::Top };
                let text = read_prop_string(prop).unwrap_or_default();
                let i = slot as usize;
                if self.sub_text[i] == text {
                    return None;
                }
                self.sub_text[i] = text.clone();
                self.sub_plain[i].then_some(EngineEvent::SubText { slot, text })
            }
            PROP_EOF_REACHED => file_ready
                .then(|| read_prop_flag(prop).map(EngineEvent::EofReached))
                .flatten(),
            PROP_MEDIA_TITLE => file_ready
                .then(|| read_prop_string(prop).map(EngineEvent::MediaTitle))
                .flatten(),
            PROP_VIDEO_WIDTH => {
                if !file_ready || self.music_mode {
                    return None;
                }
                self.video_w = read_prop_i64(prop).and_then(|v| u32::try_from(v).ok());
                if self.stretch_free {
                    self.send_scales();
                }
                Some(EngineEvent::VideoSize(self.combined_video_size()))
            }
            PROP_VIDEO_HEIGHT => {
                if !file_ready || self.music_mode {
                    return None;
                }
                self.video_h = read_prop_i64(prop).and_then(|v| u32::try_from(v).ok());
                if self.stretch_free {
                    self.send_scales();
                }
                Some(EngineEvent::VideoSize(self.combined_video_size()))
            }
            PROP_VIDEO_ROTATE => {
                if !file_ready || self.music_mode {
                    return None;
                }
                self.video_rotate = read_prop_i64(prop).unwrap_or(0);
                let mode = self.fit_mode;
                let ambient = self.ambient_wanted;
                self.apply_video_presentation(mode, ambient);
                Some(EngineEvent::VideoSize(self.combined_video_size()))
            }
            PROP_TRACK_LIST => {
                if !file_ready {
                    return None;
                }
                if prop.format == MPV_FORMAT_NODE && !prop.data.is_null() {
                    let node = unsafe { &*(prop.data as *const mpv_node) };
                    let (audio, subtitles) =
                        unsafe { parse_track_list_node(node, &self.external_sub_origins) };
                    Some(EngineEvent::Tracks { audio, subtitles })
                } else {
                    Some(EngineEvent::Tracks {
                        audio: Vec::new(),
                        subtitles: Vec::new(),
                    })
                }
            }
            _ => None,
        }
    }

    /// Who draws the two subtitles: the player (plain text) or mpv (styled ASS, pictures).
    fn sync_sub_owner(&mut self, tracks: &[SubtitleTrack], out: &mut Vec<EngineEvent>) {
        for (i, slot, prop) in [(0, SubSlot::Bottom, "sub-visibility"), (1, SubSlot::Top, "secondary-sub-visibility")] {
            let top = i == 1;
            let plain = tracks.iter().find(|t| if top { t.selected_top } else { t.selected }).map(|t| t.plain_text(top)).unwrap_or(true);
            if plain != self.sub_plain[i] {
                self.sub_plain[i] = plain;
                let _ = self.set_property_flag_async(prop, !plain);
                let text = if plain { self.sub_text[i].clone() } else { String::new() };
                out.push(EngineEvent::SubText { slot, text });
            }
        }
    }

    /// Add a sound file to the open video; `select` also plays it.
    pub fn add_external_audio(&mut self, path: &Path, title: &str, lang: Option<&str>, select: bool) -> Result<(), String> {
        let p = path.to_string_lossy();
        let flags = if select { "select" } else { "auto" };
        let rc = match lang {
            Some(l) => self.command(&["audio-add", &p, flags, title, l]),
            None => self.command(&["audio-add", &p, flags, title]),
        };
        rc.map_err(map_mpv_error).map(|_| ())
    }

    fn combined_video_size(&self) -> Option<VideoSize> {
        if self.music_mode {
            return None;
        }
        match (self.video_w, self.video_h) {
            (Some(w), Some(h)) if w > 0 && h > 0 => {
                // mpv rotates at output; a 90/270 flag means the picture shows portrait.
                let (w, h) = if self.video_rotate.rem_euclid(180) == 90 { (h, w) } else { (w, h) };
                Some(VideoSize { width: w, height: h })
            }
            _ => None,
        }
    }

    fn observe_property(&mut self, userdata: u64, name: &str, format: c_int) {
        if let Ok(c_name) = CString::new(name) {
            unsafe {
                (self.api.mpv_observe_property)(self.handle, userdata, c_name.as_ptr(), format);
            }
        }
    }

    fn set_option_str(&mut self, name: &str, value: &str) -> Result<(), c_int> {
        let c_name = CString::new(name).map_err(|_| MPV_ERROR_INVALID_PARAMETER)?;
        let c_val = CString::new(value).map_err(|_| MPV_ERROR_INVALID_PARAMETER)?;
        let rc = unsafe {
            (self.api.mpv_set_option_string)(self.handle, c_name.as_ptr(), c_val.as_ptr())
        };
        if rc < 0 {
            Err(rc)
        } else {
            Ok(())
        }
    }

    fn set_property_str_async(&mut self, name: &str, value: &str) -> Result<(), c_int> {
        let c_name = CString::new(name).map_err(|_| MPV_ERROR_INVALID_PARAMETER)?;
        let c_val = CString::new(value).map_err(|_| MPV_ERROR_INVALID_PARAMETER)?;
        let mut ptr: *const c_char = c_val.as_ptr();
        let rc = unsafe {
            (self.api.mpv_set_property_async)(
                self.handle,
                0,
                c_name.as_ptr(),
                MPV_FORMAT_STRING,
                (&mut ptr as *mut *const c_char).cast(),
            )
        };
        if rc < 0 {
            Err(rc)
        } else {
            Ok(())
        }
    }

    fn set_property_flag_async(&mut self, name: &str, value: bool) -> Result<(), c_int> {
        let c_name = CString::new(name).map_err(|_| MPV_ERROR_INVALID_PARAMETER)?;
        let mut flag: c_int = if value { 1 } else { 0 };
        let rc = unsafe {
            (self.api.mpv_set_property_async)(
                self.handle,
                0,
                c_name.as_ptr(),
                MPV_FORMAT_FLAG,
                (&mut flag as *mut c_int).cast(),
            )
        };
        if rc < 0 {
            Err(rc)
        } else {
            Ok(())
        }
    }

    fn set_property_double_async(&mut self, name: &str, value: f64) -> Result<(), c_int> {
        let c_name = CString::new(name).map_err(|_| MPV_ERROR_INVALID_PARAMETER)?;
        let mut v = value;
        let rc = unsafe {
            (self.api.mpv_set_property_async)(
                self.handle,
                0,
                c_name.as_ptr(),
                MPV_FORMAT_DOUBLE,
                (&mut v as *mut f64).cast(),
            )
        };
        if rc < 0 {
            Err(rc)
        } else {
            Ok(())
        }
    }

    fn command_async(&mut self, reply_userdata: u64, args: &[&str]) -> Result<(), c_int> {
        let mut c_args = Vec::with_capacity(args.len());
        for &a in args {
            c_args.push(CString::new(a).map_err(|_| MPV_ERROR_INVALID_PARAMETER)?);
        }
        let mut ptrs: Vec<*const c_char> = c_args.iter().map(|s| s.as_ptr()).collect();
        ptrs.push(ptr::null());
        let rc = unsafe {
            (self.api.mpv_command_async)(self.handle, reply_userdata, ptrs.as_ptr())
        };
        if rc < 0 {
            Err(rc)
        } else {
            Ok(())
        }
    }

    fn set_property_str(&mut self, name: &str, value: &str) -> Result<(), c_int> {
        let c_name = CString::new(name).map_err(|_| MPV_ERROR_INVALID_PARAMETER)?;
        let c_val = CString::new(value).map_err(|_| MPV_ERROR_INVALID_PARAMETER)?;
        let rc = unsafe {
            (self.api.mpv_set_property_string)(self.handle, c_name.as_ptr(), c_val.as_ptr())
        };
        if rc < 0 {
            Err(rc)
        } else {
            Ok(())
        }
    }

    fn get_property_i64(&self, name: &str) -> Option<i64> {
        let c_name = CString::new(name).ok()?;
        let mut val: i64 = 0;
        let rc = unsafe {
            (self.api.mpv_get_property)(
                self.handle,
                c_name.as_ptr(),
                MPV_FORMAT_INT64,
                (&mut val as *mut i64).cast(),
            )
        };
        if rc >= 0 {
            Some(val)
        } else {
            None
        }
    }

    fn get_property_double(&self, name: &str) -> Option<f64> {
        let c_name = CString::new(name).ok()?;
        let mut val: f64 = 0.0;
        let rc = unsafe {
            (self.api.mpv_get_property)(
                self.handle,
                c_name.as_ptr(),
                MPV_FORMAT_DOUBLE,
                (&mut val as *mut f64).cast(),
            )
        };
        if rc >= 0 && val.is_finite() {
            Some(val)
        } else {
            None
        }
    }

    /// Language of the subtitle that is on now: `None` = no subtitle, `Some(None)` = it does not say.
    pub fn shown_sub_lang(&self) -> Option<Option<String>> {
        self.get_property_i64("current-tracks/sub/id")?;
        let name = CString::new("current-tracks/sub/lang").ok()?;
        let raw = unsafe { (self.api.mpv_get_property_string)(self.handle, name.as_ptr()) };
        if raw.is_null() {
            return Some(None);
        }
        let lang = unsafe { std::ffi::CStr::from_ptr(raw) }.to_string_lossy().into_owned();
        unsafe { (self.api.mpv_free)(raw.cast()) };
        Some(Some(lang).filter(|l| !l.is_empty()))
    }

    fn find_sub_track_id_by_load_key(&self, load_key: &str) -> Option<i64> {
        let c_name = CString::new("track-list").ok()?;
        let mut node = mpv_node {
            u: mpv_node_u { int64: 0 },
            format: MPV_FORMAT_NONE,
        };
        let rc = unsafe {
            (self.api.mpv_get_property)(
                self.handle,
                c_name.as_ptr(),
                MPV_FORMAT_NODE,
                (&mut node as *mut mpv_node).cast(),
            )
        };
        if rc < 0 {
            return None;
        }
        let found = unsafe { find_ext_sub_id_in_node(&node, load_key) };
        unsafe {
            (self.api.mpv_free_node_contents)(&mut node);
        }
        found
    }

    fn command(&mut self, args: &[&str]) -> Result<(), c_int> {
        let mut c_args = Vec::with_capacity(args.len());
        for &a in args {
            c_args.push(CString::new(a).map_err(|_| MPV_ERROR_INVALID_PARAMETER)?);
        }
        let mut ptrs: Vec<*const c_char> = c_args.iter().map(|s| s.as_ptr()).collect();
        ptrs.push(ptr::null());
        let rc = unsafe { (self.api.mpv_command)(self.handle, ptrs.as_ptr()) };
        if rc < 0 {
            Err(rc)
        } else {
            Ok(())
        }
    }
}

impl Drop for MpvEngine {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                (self.api.mpv_set_wakeup_callback)(self.handle, None, ptr::null_mut());
                (self.api.mpv_terminate_destroy)(self.handle);
            }
            self.handle = ptr::null_mut();
        }
    }
}

/// Width and height that make a film of shape `film`, fitted into a window of shape `view`, fill it.
fn stretch_base(film: f64, view: f64) -> (f64, f64) {
    let r = film / view.max(1e-3);
    if r > 1.0 { (1.0, r) } else { (1.0 / r.max(1e-3), 1.0) }
}

/// Native mpv picture-fit modes matching `VIDEO_FITS` ("fit", "fill", "stretch", "original").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoFitMode {
    Fit,
    Fill,
    Stretch,
    Original,
}

impl VideoFitMode {
    pub fn from_setting(s: &str) -> Self {
        match s {
            "fill" => Self::Fill,
            "stretch" => Self::Stretch,
            "original" => Self::Original,
            _ => Self::Fit,
        }
    }

    /// Native `(keepaspect, panscan, video-unscaled)` triple for mpv.
    /// Uses mpv's built-in modes directly (never `video-aspect-override` or per-frame scale tweens),
    /// so switches happen in one clean step with zero GPU FBO churn and window resizes stay native.
    pub fn mpv_props(self) -> (bool, f64, &'static str) {
        match self {
            Self::Fit => (true, 0.0, "no"),
            Self::Fill => (true, 1.0, "no"),
            Self::Stretch => (false, 0.0, "no"),
            Self::Original => (true, 0.0, "downscale-big"),
        }
    }
}

/// GPU shader that replaces black letterbox/pillarbox bars in Fit mode with a soft,
/// edge-stretched blurred glow from the live frame (<0.05 ms on GPU, 0 CPU).
const AMBIENT_BARS_GLSL: &str = r#"//!HOOK MAIN
//!BIND HOOKED
//!SAVE RAWVID
//!WIDTH HOOKED.w
//!HEIGHT HOOKED.h
//!COMPONENTS 4

vec4 hook() {
    return HOOKED_tex(HOOKED_pos);
}

//!HOOK MAIN
//!BIND HOOKED
//!SAVE AMB1
//!WIDTH 48
//!HEIGHT 27
//!COMPONENTS 4

vec4 hook() {
    vec2 p = HOOKED_pos;
    vec2 dx = vec2(1.0 / 48.0, 0.0);
    vec4 c = vec4(0.0);
    c += HOOKED_tex(clamp(p - dx * 3.0, 0.001, 0.999)) * 0.06;
    c += HOOKED_tex(clamp(p - dx * 2.0, 0.001, 0.999)) * 0.12;
    c += HOOKED_tex(clamp(p - dx * 1.0, 0.001, 0.999)) * 0.19;
    c += HOOKED_tex(clamp(p,            0.001, 0.999)) * 0.26;
    c += HOOKED_tex(clamp(p + dx * 1.0, 0.001, 0.999)) * 0.19;
    c += HOOKED_tex(clamp(p + dx * 2.0, 0.001, 0.999)) * 0.12;
    c += HOOKED_tex(clamp(p + dx * 3.0, 0.001, 0.999)) * 0.06;
    return c;
}

//!HOOK MAIN
//!BIND AMB1
//!SAVE AMB2
//!WIDTH 48
//!HEIGHT 27
//!COMPONENTS 4

vec4 hook() {
    vec2 p = AMB1_pos;
    vec2 dy = vec2(0.0, 1.0 / 27.0);
    vec4 c = vec4(0.0);
    c += AMB1_tex(clamp(p - dy * 3.0, 0.001, 0.999)) * 0.06;
    c += AMB1_tex(clamp(p - dy * 2.0, 0.001, 0.999)) * 0.12;
    c += AMB1_tex(clamp(p - dy * 1.0, 0.001, 0.999)) * 0.19;
    c += AMB1_tex(clamp(p,            0.001, 0.999)) * 0.26;
    c += AMB1_tex(clamp(p + dy * 1.0, 0.001, 0.999)) * 0.19;
    c += AMB1_tex(clamp(p + dy * 2.0, 0.001, 0.999)) * 0.12;
    c += AMB1_tex(clamp(p + dy * 3.0, 0.001, 0.999)) * 0.06;
    return c;
}

//!HOOK OUTPUT
//!BIND HOOKED
//!BIND RAWVID
//!BIND AMB2

vec4 hook() {
    vec2 p = HOOKED_pos;
    float win_ar = HOOKED_size.x / max(HOOKED_size.y, 1.0);
    float vid_ar = RAWVID_size.x / max(RAWVID_size.y, 1.0);
    if (abs(win_ar - vid_ar) < 0.008) {
        return HOOKED_tex(p);
    }

    if (vid_ar > win_ar) {
        float bar = 0.5 * (1.0 - win_ar / vid_ar);
        if (p.y >= bar && p.y <= 1.0 - bar) {
            float vy = (p.y - bar) / (1.0 - 2.0 * bar);
            return RAWVID_tex(vec2(p.x, vy));
        }
        float d = (p.y < bar) ? (bar - p.y) / max(bar, 0.001) : (p.y - (1.0 - bar)) / max(bar, 0.001);
        float sy = (p.y < bar) ? (0.02 + d * 0.22) : (0.98 - d * 0.22);
        vec3 glow = (AMB2_tex(vec2(clamp(p.x - 0.015, 0.001, 0.999), sy)).rgb
                   + AMB2_tex(vec2(p.x, sy)).rgb * 2.0
                   + AMB2_tex(vec2(clamp(p.x + 0.015, 0.001, 0.999), sy)).rgb) * 0.25;
        float atten = mix(0.84, 0.26, pow(clamp(d, 0.0, 1.0), 0.85));
        float seam = smoothstep(0.0, 0.05, d);
        vec3 edge_vid = RAWVID_tex(vec2(p.x, p.y < bar ? 0.002 : 0.998)).rgb;
        vec3 col = mix(mix(edge_vid, glow, 0.72) * 0.88, glow * atten, seam);
        return vec4(col, 1.0);
    } else {
        float bar = 0.5 * (1.0 - vid_ar / win_ar);
        if (p.x >= bar && p.x <= 1.0 - bar) {
            float vx = (p.x - bar) / (1.0 - 2.0 * bar);
            return RAWVID_tex(vec2(vx, p.y));
        }
        float d = (p.x < bar) ? (bar - p.x) / max(bar, 0.001) : (p.x - (1.0 - bar)) / max(bar, 0.001);
        float sx = (p.x < bar) ? (0.02 + d * 0.22) : (0.98 - d * 0.22);
        vec3 glow = (AMB2_tex(vec2(sx, clamp(p.y - 0.015, 0.001, 0.999))).rgb
                   + AMB2_tex(vec2(sx, p.y)).rgb * 2.0
                   + AMB2_tex(vec2(sx, clamp(p.y + 0.015, 0.001, 0.999))).rgb) * 0.25;
        float atten = mix(0.84, 0.26, pow(clamp(d, 0.0, 1.0), 0.85));
        float seam = smoothstep(0.0, 0.05, d);
        vec3 edge_vid = RAWVID_tex(vec2(p.x < bar ? 0.002 : 0.998, p.y)).rgb;
        vec3 col = mix(mix(edge_vid, glow, 0.72) * 0.88, glow * atten, seam);
        return vec4(col, 1.0);
    }
}
"#;

fn write_ambient_shader(shader_cache: Option<&Path>) -> Option<PathBuf> {
    let dir = shader_cache
        .map(Path::to_path_buf)
        .unwrap_or_else(|| env::temp_dir().join("rplayer-shaders"));
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("ambient_bars.glsl");
    let same = std::fs::read_to_string(&path).ok().as_deref() == Some(AMBIENT_BARS_GLSL);
    if !same {
        std::fs::write(&path, AMBIENT_BARS_GLSL).ok()?;
    }
    Some(path)
}

pub fn bundled_fonts_dir() -> Option<PathBuf> {
    let exe = env::current_exe().ok()?;
    let dir = exe.parent()?.join("fonts");
    if dir.is_dir() {
        Some(dir)
    } else {
        None
    }
}

fn read_prop_double(prop: &mpv_event_property) -> Option<f64> {
    if prop.format == MPV_FORMAT_DOUBLE && !prop.data.is_null() {
        let v = unsafe { *(prop.data as *const f64) };
        if v.is_finite() {
            return Some(v);
        }
    }
    None
}

fn read_prop_i64(prop: &mpv_event_property) -> Option<i64> {
    if prop.format == MPV_FORMAT_INT64 && !prop.data.is_null() {
        return Some(unsafe { *(prop.data as *const i64) });
    }
    None
}

fn read_prop_flag(prop: &mpv_event_property) -> Option<bool> {
    if prop.format == MPV_FORMAT_FLAG && !prop.data.is_null() {
        return Some(unsafe { *(prop.data as *const c_int) } != 0);
    }
    None
}

fn read_prop_string(prop: &mpv_event_property) -> Option<String> {
    if prop.format == MPV_FORMAT_STRING && !prop.data.is_null() {
        let s_ptr = unsafe { *(prop.data as *const *const c_char) };
        if !s_ptr.is_null() {
            return Some(
                unsafe { CStr::from_ptr(s_ptr) }
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }
    None
}

unsafe fn parse_screenshot_raw_node(root: &mpv_node) -> Option<RawVideoFrame> {
    if root.format != MPV_FORMAT_NODE_MAP || root.u.list.is_null() {
        return None;
    }
    let map = &*root.u.list;
    let w = node_map_get(map, "w").and_then(|n| node_as_i64(n))?;
    let h = node_map_get(map, "h").and_then(|n| node_as_i64(n))?;
    let stride = node_map_get(map, "stride").and_then(|n| node_as_i64(n))?;
    let fmt = node_map_get(map, "format").and_then(|n| node_as_str(n))?;
    if !matches!(fmt.as_str(), "bgr0" | "bgra") {
        return None;
    }
    let data_node = node_map_get(map, "data")?;
    if data_node.format != MPV_FORMAT_BYTE_ARRAY || data_node.u.ba.is_null() {
        return None;
    }
    let ba = &*data_node.u.ba;
    let w = u32::try_from(w).ok()?;
    let h = u32::try_from(h).ok()?;
    let stride = usize::try_from(stride).ok()?;
    if w == 0 || h == 0 || w > 16_384 || h > 16_384 {
        return None;
    }
    let row_bytes = (w as usize).checked_mul(4)?;
    if stride < row_bytes {
        return None;
    }
    let needed = (h as usize - 1).checked_mul(stride)?.checked_add(row_bytes)?;
    if ba.data.is_null() || ba.size < needed {
        return None;
    }
    let out_len = row_bytes.checked_mul(h as usize)?;
    let mut data = vec![0u8; out_len];
    let src = ba.data.cast::<u8>();
    if stride == row_bytes {
        ptr::copy_nonoverlapping(src, data.as_mut_ptr(), out_len);
    } else {
        for y in 0..(h as usize) {
            ptr::copy_nonoverlapping(
                src.add(y * stride),
                data.as_mut_ptr().add(y * row_bytes),
                row_bytes,
            );
        }
    }
    Some(RawVideoFrame {
        width: w,
        height: h,
        stride: row_bytes as u32,
        data,
    })
}

unsafe fn node_map_get<'a>(list: &'a mpv_node_list, key: &str) -> Option<&'a mpv_node> {
    if list.num <= 0 || list.values.is_null() || list.keys.is_null() {
        return None;
    }
    let n = list.num as usize;
    for i in 0..n {
        let k_ptr = *list.keys.add(i);
        if k_ptr.is_null() {
            continue;
        }
        if CStr::from_ptr(k_ptr).to_bytes() == key.as_bytes() {
            return Some(&*list.values.add(i));
        }
    }
    None
}

unsafe fn node_as_str(node: &mpv_node) -> Option<String> {
    if node.format == MPV_FORMAT_STRING && !node.u.string.is_null() {
        Some(
            CStr::from_ptr(node.u.string)
                .to_string_lossy()
                .into_owned(),
        )
    } else {
        None
    }
}

unsafe fn node_as_i64(node: &mpv_node) -> Option<i64> {
    if node.format == MPV_FORMAT_INT64 {
        Some(node.u.int64)
    } else {
        None
    }
}

unsafe fn node_as_flag(node: &mpv_node) -> Option<bool> {
    if node.format == MPV_FORMAT_FLAG {
        Some(node.u.flag != 0)
    } else {
        None
    }
}

unsafe fn parse_track_list_node(
    root: &mpv_node,
    external_origins: &HashMap<String, String>,
) -> (Vec<AudioTrack>, Vec<SubtitleTrack>) {
    let mut audio = Vec::new();
    let mut subtitles = Vec::new();

    if root.format != MPV_FORMAT_NODE_ARRAY || root.u.list.is_null() {
        return (audio, subtitles);
    }
    let arr = &*root.u.list;
    if arr.num <= 0 || arr.values.is_null() {
        return (audio, subtitles);
    }

    for i in 0..(arr.num as usize) {
        let item = &*arr.values.add(i);
        if item.format != MPV_FORMAT_NODE_MAP || item.u.list.is_null() {
            continue;
        }
        let map = &*item.u.list;
        let Some(kind) = node_map_get(map, "type").and_then(|n| node_as_str(n)) else {
            continue;
        };
        let Some(id) = node_map_get(map, "id").and_then(|n| node_as_i64(n)) else {
            continue;
        };
        let title_opt = node_map_get(map, "title")
            .and_then(|n| node_as_str(n))
            .filter(|s| !s.trim().is_empty());
        let lang = node_map_get(map, "lang")
            .and_then(|n| node_as_str(n))
            .filter(|s| !s.trim().is_empty());
        let selected = node_map_get(map, "selected")
            .and_then(|n| node_as_flag(n))
            .unwrap_or(false);

        match kind.as_str() {
            "audio" => {
                let codec = node_map_get(map, "codec").and_then(|n| node_as_str(n));
                let channels = node_map_get(map, "demux-channel-count")
                    .and_then(|n| node_as_i64(n))
                    .and_then(|c| u32::try_from(c).ok());
                let title = title_opt
                    .or_else(|| lang.clone())
                    .unwrap_or_else(|| format!("Audio {id}"));
                audio.push(AudioTrack {
                    id,
                    title,
                    lang,
                    codec,
                    channels,
                    selected,
                    external_path: node_map_get(map, "external-filename").and_then(|n| node_as_str(n)).filter(|s| !s.trim().is_empty()),
                });
            }
            "sub" => {
                let external = node_map_get(map, "external")
                    .and_then(|n| node_as_flag(n))
                    .unwrap_or(false);
                let raw_ext_path = node_map_get(map, "external-filename")
                    .and_then(|n| node_as_str(n))
                    .filter(|s| !s.trim().is_empty());
                let external_path = raw_ext_path.map(|p| {
                    let key = normalize_path_key(Path::new(&p));
                    external_origins.get(&key).cloned().unwrap_or(p)
                });
                let title = title_opt
                    .or_else(|| {
                        external_path.as_deref().and_then(|p| {
                            Path::new(p)
                                .file_name()
                                .and_then(|n| n.to_str())
                                .map(str::to_string)
                        })
                    })
                    .or_else(|| lang.clone())
                    .unwrap_or_else(|| format!("Subtitle {id}"));
                let main_sel = node_map_get(map, "main-selection").and_then(|n| node_as_i64(n));
                let selected_bottom = selected && main_sel != Some(1);
                let selected_top = selected && main_sel == Some(1);
                subtitles.push(SubtitleTrack {
                    id,
                    title,
                    lang,
                    external,
                    external_path,
                    selected: selected_bottom,
                    selected_top,
                    codec: node_map_get(map, "codec").and_then(|n| node_as_str(n)),
                });
            }
            _ => {}
        }
    }

    (audio, subtitles)
}

unsafe fn find_ext_sub_id_in_node(root: &mpv_node, load_key: &str) -> Option<i64> {
    if root.format != MPV_FORMAT_NODE_ARRAY || root.u.list.is_null() {
        return None;
    }
    let arr = &*root.u.list;
    if arr.num <= 0 || arr.values.is_null() {
        return None;
    }
    let mut fallback_last: Option<i64> = None;
    for i in (0..(arr.num as usize)).rev() {
        let item = &*arr.values.add(i);
        if item.format != MPV_FORMAT_NODE_MAP || item.u.list.is_null() {
            continue;
        }
        let map = &*item.u.list;
        if node_map_get(map, "type").and_then(|n| node_as_str(n)).as_deref() != Some("sub") {
            continue;
        }
        let Some(id) = node_map_get(map, "id").and_then(|n| node_as_i64(n)) else {
            continue;
        };
        let is_ext = node_map_get(map, "external")
            .and_then(|n| node_as_flag(n))
            .unwrap_or(false);
        if is_ext && fallback_last.is_none() {
            fallback_last = Some(id);
        }
        if let Some(ext) = node_map_get(map, "external-filename").and_then(|n| node_as_str(n)) {
            if normalize_path_key(Path::new(&ext)) == load_key {
                return Some(id);
            }
        }
    }
    fallback_last
}

/// Convert a pixel height reserved for the UI control bar into mpv's 720p virtual `sub-margin-y`.
pub fn compute_sub_margin_y(margin_px: u32, window_height_px: u32) -> i64 {
    if margin_px == 0 {
        return MIN_SUB_MARGIN_Y;
    }
    let scaled = if window_height_px > 0 {
        ((margin_px as f64) * 720.0 / (window_height_px as f64)).round() as i64
    } else {
        margin_px as i64
    };
    (scaled + 10).clamp(MIN_SUB_MARGIN_Y, MAX_SUB_MARGIN_Y)
}

/// Select the subtitle font family, prioritizing bundled/installed Vazirmatn -> Segoe UI -> Tahoma.
pub fn resolve_subtitle_font(configured: &str) -> String {
    let trimmed = configured.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }

    static AUTO_FONT: OnceLock<String> = OnceLock::new();
    AUTO_FONT
        .get_or_init(|| {
            let mut font_dirs: Vec<PathBuf> = Vec::with_capacity(3);
            if let Some(bundled) = bundled_fonts_dir() {
                font_dirs.push(bundled);
            }
            if let Some(local) = env::var_os("LOCALAPPDATA") {
                font_dirs.push(
                    PathBuf::from(local)
                        .join("Microsoft")
                        .join("Windows")
                        .join("Fonts"),
                );
            }
            if let Some(windir) = env::var_os("WINDIR") {
                font_dirs.push(PathBuf::from(windir).join("Fonts"));
            }

            const VAZIR_FILES: &[&str] = &[
                "Vazirmatn-Medium.ttf",
                "Vazirmatn-Regular.ttf",
                "Vazirmatn[wght].ttf",
                "Vazirmatn-VF.ttf",
            ];
            for dir in &font_dirs {
                for candidate in VAZIR_FILES {
                    if dir.join(candidate).exists() {
                        return "Vazirmatn Medium".to_string();
                    }
                }
            }

            for dir in &font_dirs {
                if dir.join("segoeui.ttf").exists() {
                    return "Segoe UI".to_string();
                }
            }

            "Tahoma".to_string()
        })
        .clone()
}

/// True when the file starts like a playlist, an EDL or a CUE sheet: mpv would open what it names.
fn is_playlist_file(path: &Path) -> bool {
    use std::io::Read;
    const HEAD: u64 = 4096;
    let mut head = Vec::new();
    let Ok(f) = std::fs::File::open(path) else {
        return false;
    };
    if f.take(HEAD).read_to_end(&mut head).is_err() {
        return false;
    }
    is_playlist_head(&head, head.len() as u64 == HEAD)
}

fn is_playlist_head(head: &[u8], cut: bool) -> bool {
    // mpv also reads UTF-16 playlists with a byte order mark.
    let text = match head {
        [0xFF, 0xFE, rest @ ..] | [0xFE, 0xFF, rest @ ..] => {
            let le = head[0] == 0xFF;
            let units: Vec<u16> = rest
                .chunks_exact(2)
                .map(|c| if le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) })
                .collect();
            String::from_utf16_lossy(&units)
        }
        _ => String::from_utf8_lossy(head.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(head)).into_owned(),
    };
    let start = text.trim_start().to_ascii_lowercase();
    if start.starts_with("#extm3u") || start.starts_with("[playlist]") || start.starts_with("# mpv edl") {
        return true;
    }
    // A CUE sheet: every line is a CUE command (the last one may be cut off).
    const CUE: &[&str] = &[
        "rem", "catalog", "cdtextfile", "file", "flags", "index", "isrc", "performer", "postgap",
        "pregap", "songwriter", "title", "track",
    ];
    let mut lines: Vec<&str> = start.lines().collect();
    if cut {
        lines.pop();
    }
    let mut words = lines.iter().filter_map(|l| l.split_whitespace().next()).peekable();
    words.peek().is_some() && words.all(|w| CUE.contains(&w))
}

/// Returns true if `path` resides on a UNC share or mapped network drive (`DRIVE_REMOTE`).
pub(crate) fn is_network_path(path: &Path) -> bool {
    let s = path.to_string_lossy();
    let rest = if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        let _ = unc;
        return true;
    } else if let Some(local) = s.strip_prefix(r"\\?\") {
        local
    } else if s.starts_with(r"\\") {
        return true;
    } else {
        s.as_ref()
    };
    let bytes = rest.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let root = format!("{}:\\", bytes[0] as char);
        let wide: Vec<u16> = OsStr::new(&root)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        return unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) } == DRIVE_REMOTE_TYPE;
    }
    false
}

/// Map libmpv numeric error codes into short, user-friendly English strings.
pub fn map_mpv_error(code: c_int) -> String {
    match code {
        MPV_ERROR_LOADING_FAILED => "Could not open this media file.".to_string(),
        MPV_ERROR_UNKNOWN_FORMAT => "Unsupported media format.".to_string(),
        MPV_ERROR_UNSUPPORTED => "Unsupported codec or media stream.".to_string(),
        MPV_ERROR_NOTHING_TO_PLAY => "No playable video or audio stream found.".to_string(),
        MPV_ERROR_VO_INIT_FAILED => "Could not initialize video output.".to_string(),
        MPV_ERROR_AO_INIT_FAILED => "Could not initialize audio output.".to_string(),
        _ => "Playback failed for this file.".to_string(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn playlists_are_told_from_media() {
        let yes: &[&[u8]] = &[
            b"#EXTM3U\n\\\\host\\share\\a.mp4\n",
            b"\xEF\xBB\xBF\r\n#extm3u\r\n",
            b"\xFF\xFE#\0E\0X\0T\0M\x003\0U\0",
            b"[playlist]\nFile1=x",
            b"# mpv EDL v0\nx.mp4\n",
            b"REM GENRE Pop\r\nFILE \"a.wav\" WAVE\r\n  TRACK 01 AUDIO\r\n    INDEX 01 00:00:00\r\n",
        ];
        for h in yes {
            assert!(super::is_playlist_head(h, false), "{h:?}");
        }
        let no: &[&[u8]] = &[b"", b"\x1A\x45\xDF\xA3\x01\0\0", b"\0\0\0\x20ftypisom", b"RIFF\0\0\0\0WAVE", b"ID3\x04\0", b"title of a text file\nand more"];
        for h in no {
            assert!(!super::is_playlist_head(h, false), "{h:?}");
        }
    }

    use super::*;

    #[test]
    fn sub_margin_scales_to_720p_virtual_grid_with_bounds() {
        assert_eq!(compute_sub_margin_y(0, 1080), MIN_SUB_MARGIN_Y);
        assert_eq!(compute_sub_margin_y(108, 1080), 82);
        assert_eq!(compute_sub_margin_y(1000, 720), MAX_SUB_MARGIN_Y);
    }

    #[test]
    fn video_fit_modes_map_to_native_mpv_properties() {
        let (x, y) = super::stretch_base(2.4, 1.6);
        assert!(x == 1.0 && (y - 1.5).abs() < 1e-9);
        assert_eq!(super::stretch_base(1.0, 2.0), (2.0, 1.0));
        assert_eq!(VideoFitMode::from_setting("fit").mpv_props(), (true, 0.0, "no"));
        assert_eq!(VideoFitMode::from_setting("fill").mpv_props(), (true, 1.0, "no"));
        assert_eq!(VideoFitMode::from_setting("stretch").mpv_props(), (false, 0.0, "no"));
        assert_eq!(VideoFitMode::from_setting("original").mpv_props(), (true, 0.0, "downscale-big"));
        assert_eq!(VideoFitMode::from_setting("unknown"), VideoFitMode::Fit);
    }

    #[test]
    fn subtitle_font_respects_user_setting_and_has_fallback() {
        assert_eq!(resolve_subtitle_font("IRANSans"), "IRANSans");
        let auto = resolve_subtitle_font("   ");
        assert!(matches!(
            auto.as_str(),
            "Vazirmatn" | "Vazirmatn Medium" | "Segoe UI" | "Tahoma"
        ));
    }

    #[test]
    fn error_mapping_returns_clean_user_messages() {
        assert!(!map_mpv_error(MPV_ERROR_LOADING_FAILED).contains("mpv"));
        assert!(!map_mpv_error(MPV_ERROR_UNKNOWN_FORMAT).contains("-17"));
        assert!(EngineError::DllMissing.user_message().contains("libmpv-2.dll"));
    }
}
