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
const REPLY_SEEK: u64 = 0x5EED_0001;
const REPLY_LOAD_MASK: u64 = 0x4C4F_0000_0000_0000;
const REPLY_LOAD_GEN_MASK: u64 = 0x0000_FFFF_FFFF_FFFF;

use crate::core::command::{clamp_speed, clamp_volume, SeekMode, SubSlot};
use crate::core::paths::normalize_path_key;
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
    fit: Option<VideoFit>,
    /// The video output was opened before the first file; let it go again with the last one.
    vo_preopened: bool,
    seek_in_flight: bool,
    pending_seek: Option<(f64, SeekMode)>,
    load_gen: u64,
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
            fit: None,
            vo_preopened: preopen_vo,
            seek_in_flight: false,
            pending_seek: None,
            load_gen: 0,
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

        let init_options: &[(&str, &str)] = &[
            ("wid", &wid_str),
            ("vo", "gpu"),
            ("gpu-api", "d3d11"),
            ("gpu-context", "d3d11"),
            ("icc-profile-auto", "no"),
            ("d3d11-exclusive-fs", "no"),
            ("hwdec", hwdec),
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
            ("cover-art-auto", "no"),
            ("autoload-files", "no"),
            ("ytdl", "no"),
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
            ("volume-max", "150"),
            ("volume", &vol),
            ("mute", mute),
            ("audio-client-name", "Rust Video Player"),
        ];

        for &(k, v) in init_options {
            let _ = engine.set_option_str(k, v);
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
        self.external_sub_origins.clear();
        self.external_sub_caches.clear();
        self.video_w = None;
        self.video_h = None;
        self.video_rotate = 0;
        self.seek_in_flight = false;
        self.pending_seek = None;
        self.load_gen = self.load_gen.wrapping_add(1);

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
        let reply_id = REPLY_LOAD_MASK | (self.load_gen & REPLY_LOAD_GEN_MASK);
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
        let _ = self.set_property_str_async("start", "none");
        let _ = self.set_property_str_async("secondary-sid", "no");
        let _ = self.set_property_double_async("sub-delay", 0.0);
        let _ = self.set_property_double_async("secondary-sub-delay", 0.0);
        let _ = self.command_async(0, &["stop"]);
    }

    pub fn set_paused(&mut self, paused: bool) {
        let _ = self.set_property_flag_async("pause", paused);
    }

    pub fn seek_abs(&mut self, seconds: f64, mode: SeekMode) {
        if !seconds.is_finite() {
            return;
        }
        let sec = seconds.max(0.0);
        if self.seek_in_flight {
            // Coalesce while mpv is still executing the previous seek: keep only the newest target.
            self.pending_seek = Some((sec, mode));
            return;
        }
        self.send_seek_abs_async(sec, mode);
    }

    fn send_seek_abs_async(&mut self, seconds: f64, mode: SeekMode) {
        let target = format!("{seconds:.3}");
        let flags = match mode {
            SeekMode::Exact => "absolute+exact",
            SeekMode::Keyframe => "absolute+keyframes",
        };
        if self
            .command_async(REPLY_SEEK, &["seek", &target, flags])
            .is_ok()
        {
            self.seek_in_flight = true;
        }
    }

    pub fn seek_rel(&mut self, seconds: f64, mode: SeekMode) {
        if !seconds.is_finite() {
            return;
        }
        let delta = format!("{seconds:.3}");
        let flags = match mode {
            SeekMode::Exact => "relative+exact",
            SeekMode::Keyframe => "relative+keyframes",
        };
        let _ = self.command_async(0, &["seek", &delta, flags]);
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

    pub fn set_video_fit(&mut self, f: VideoFit) {
        if self.fit == Some(f) {
            return;
        }
        // mpv ignores the other four while the shape is free, so the switch between the two happens with no jump.
        if f.keep_shape {
            for (k, v) in [("panscan", f.panscan), ("video-zoom", f.zoom), ("video-scale-x", f.scale_x), ("video-scale-y", f.scale_y)] {
                let _ = self.set_property_double_async(k, v);
            }
        }
        if self.fit.map(|o| o.keep_shape) != Some(f.keep_shape) {
            let _ = self.set_property_flag_async("keepaspect", f.keep_shape);
        }
        self.fit = Some(f);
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
        if old.volume != settings.volume {
            self.set_volume(settings.volume);
        }
        if old.muted != settings.muted {
            self.set_muted(settings.muted);
        }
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
                    out.push(EngineEvent::StartFile);
                }
                MPV_EVENT_FILE_LOADED => {
                    if std::mem::take(&mut self.vo_preopened) {
                        let _ = self.set_property_str_async("force-window", "no");
                    }
                    out.push(EngineEvent::FileLoaded);
                }
                MPV_EVENT_PLAYBACK_RESTART => {
                    out.push(EngineEvent::FirstFrame);
                }
                MPV_EVENT_COMMAND_REPLY => {
                    if ev.reply_userdata == REPLY_SEEK {
                        if let Some((sec, mode)) = self.pending_seek.take() {
                            self.send_seek_abs_async(sec, mode);
                        } else {
                            self.seek_in_flight = false;
                        }
                    } else if (ev.reply_userdata & REPLY_LOAD_MASK) == REPLY_LOAD_MASK
                        && ev.error < 0
                    {
                        let gen = ev.reply_userdata & REPLY_LOAD_GEN_MASK;
                        if gen == (self.load_gen & REPLY_LOAD_GEN_MASK) {
                            out.push(EngineEvent::EndFile {
                                eof: false,
                                replaced: false,
                                error: Some(map_mpv_error(ev.error)),
                            });
                        }
                    }
                }
                MPV_EVENT_END_FILE => {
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

        match ev.reply_userdata {
            PROP_TIME_POS => read_prop_double(prop).map(EngineEvent::Position),
            PROP_DURATION => read_prop_double(prop).map(EngineEvent::Duration),
            PROP_PAUSE => read_prop_flag(prop).map(EngineEvent::Paused),
            PROP_PAUSED_FOR_CACHE => read_prop_flag(prop).map(EngineEvent::Buffering),
            PROP_VOLUME => read_prop_double(prop).map(|v| EngineEvent::Volume(clamp_volume(v))),
            PROP_MUTE => read_prop_flag(prop).map(EngineEvent::Muted),
            PROP_SPEED => read_prop_double(prop).map(|s| EngineEvent::Speed(clamp_speed(s))),
            PROP_SUB_DELAY => read_prop_double(prop).map(EngineEvent::SubDelay),
            PROP_SUB_DELAY_TOP => read_prop_double(prop).map(EngineEvent::SubDelayTop),
            PROP_SUB_TEXT | PROP_SUB_TEXT_TOP => {
                let slot = if ev.reply_userdata == PROP_SUB_TEXT { SubSlot::Bottom } else { SubSlot::Top };
                let text = read_prop_string(prop).unwrap_or_default();
                let i = slot as usize;
                if self.sub_text[i] == text {
                    return None;
                }
                self.sub_text[i] = text.clone();
                self.sub_plain[i].then_some(EngineEvent::SubText { slot, text })
            }
            PROP_EOF_REACHED => read_prop_flag(prop).map(EngineEvent::EofReached),
            PROP_MEDIA_TITLE => read_prop_string(prop).map(EngineEvent::MediaTitle),
            PROP_VIDEO_WIDTH => {
                self.video_w = read_prop_i64(prop).and_then(|v| u32::try_from(v).ok());
                Some(EngineEvent::VideoSize(self.combined_video_size()))
            }
            PROP_VIDEO_HEIGHT => {
                self.video_h = read_prop_i64(prop).and_then(|v| u32::try_from(v).ok());
                Some(EngineEvent::VideoSize(self.combined_video_size()))
            }
            PROP_VIDEO_ROTATE => {
                self.video_rotate = read_prop_i64(prop).unwrap_or(0);
                Some(EngineEvent::VideoSize(self.combined_video_size()))
            }
            PROP_TRACK_LIST => {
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

/// What mpv needs to show the picture in one of the ways of `VIDEO_FITS`, or on the way from one to another.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VideoFit {
    pub keep_shape: bool,
    pub panscan: f64,
    pub zoom: f64,
    pub scale_x: f64,
    pub scale_y: f64,
}

impl VideoFit {
    /// `weights`: fill, stretch, original (0..1). Sizes in real pixels.
    pub fn new(weights: [f32; 3], window: (u32, u32), video: (u32, u32)) -> Self {
        let [fill, stretch, original] = weights.map(f64::from);
        let (w, h, vw, vh) = (window.0.max(1) as f64, window.1.max(1) as f64, video.0.max(1) as f64, video.1.max(1) as f64);
        // Over 1: bars at the sides; under 1: above and below.
        let bars = (w / h) / (vw / vh);
        let fit = (w / vw).min(h / vh);
        Self {
            keep_shape: stretch < 0.999,
            panscan: fill,
            // A film larger than the window stays whole.
            zoom: (1.0 / fit).log2().min(0.0) * original,
            scale_x: bars.max(1.0).powf(stretch),
            scale_y: bars.recip().max(1.0).powf(stretch),
        }
    }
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
    use super::*;

    #[test]
    fn sub_margin_scales_to_720p_virtual_grid_with_bounds() {
        assert_eq!(compute_sub_margin_y(0, 1080), MIN_SUB_MARGIN_Y);
        assert_eq!(compute_sub_margin_y(108, 1080), 82);
        assert_eq!(compute_sub_margin_y(1000, 720), MAX_SUB_MARGIN_Y);
    }

    #[test]
    fn picture_fit_numbers() {
        let film = (1280, 536);
        let f = |w: [f32; 3]| VideoFit::new(w, (1920, 1080), film);
        assert_eq!(f([0.0; 3]), VideoFit { keep_shape: true, panscan: 0.0, zoom: 0.0, scale_x: 1.0, scale_y: 1.0 });
        assert_eq!(f([1.0, 0.0, 0.0]).panscan, 1.0);
        let s = f([0.0, 1.0, 0.0]);
        // The fitted picture is 804 high and has to grow to 1080.
        assert!(!s.keep_shape && s.scale_x == 1.0 && (s.scale_y - 1080.0 / 804.0).abs() < 1e-9, "{s:?}");
        let o = f([0.0, 0.0, 1.0]);
        assert!((o.zoom.exp2() - 1280.0 / 1920.0).abs() < 1e-9);
        assert_eq!(VideoFit::new([0.0, 0.0, 1.0], (640, 360), film).zoom, 0.0, "never larger than the window");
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
