use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::env;
use std::ffi::{c_void, OsStr};
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread;

use rust_video_player::core::looks::{FilmLook, LookStore};
use rust_video_player::core::command::{clamp_speed, clamp_video_scale, clamp_volume};
use rust_video_player::core::keymap::Modifiers;
use rust_video_player::core::paths::{
    data_dir, display_title, is_audio_path, is_subtitle_path, is_video_path, normalize_path_key,
    prune_cache_dir, shader_cache_dir, subtitle_cache_dir, AUDIO_EXTENSIONS,
    SUBTITLE_EXTENSIONS, VIDEO_EXTENSIONS,
};
use rust_video_player::core::playlist::natural_cmp_ci;
use rust_video_player::core::settings::SETTINGS_FILE_NAME;
use rust_video_player::core::shared;
use rust_video_player::core::resume::MUSIC_RESUME_MIN_DURATION;
use rust_video_player::core::subtitles::{
    choose_external_sub, detect_language_from_filename, discover_external_audio, discover_external_subtitles, prepare_utf8_subtitle_file,
    DiscoveredSubtitle, PreparedSubtitle,
};
use rust_video_player::core::tags::fallback_track_info;
use rust_video_player::{
    Command, FolderPlaylist, Keymap, LrcTrack, MusicPlayOrder, PeriodicSaver, PlayMode,
    PlayerState, PlaylistOrderStore, ResumeStore, SeekMode, Settings, SettingsStore, SubSlot,
    TrackInfo, VolumeStore, WindowBounds,
};
use windows::core::{GUID, HRESULT, PCSTR, PCWSTR};
use windows::Win32::Foundation::{
    E_NOINTERFACE, E_POINTER, HINSTANCE, HMODULE, HWND, LPARAM, LRESULT, POINT, RECT, S_OK,
    WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmInvalidateIconicBitmaps, DwmSetIconicLivePreviewBitmap, DwmSetIconicThumbnail,
    DwmSetWindowAttribute, DWMWINDOWATTRIBUTE, DWMWA_FORCE_ICONIC_REPRESENTATION,
    DWMWA_HAS_ICONIC_BITMAP, DWMWA_USE_IMMERSIVE_DARK_MODE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, DeleteObject, EndPaint, FillRect, GetMonitorInfoW, GetStockObject,
    MonitorFromRect, MonitorFromWindow, ScreenToClient, BLACK_BRUSH, HBITMAP, HBRUSH, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, PAINTSTRUCT,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoTaskMemFree, IBindCtx, CLSCTX_INPROC_SERVER,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Power::{
    SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TME_NONCLIENT,
    TRACKMOUSEEVENT, VK_CONTROL, VK_F4, VK_MENU, VK_SHIFT, VK_SPACE,
};
use windows::Win32::UI::Shell::THBN_CLICKED;
use windows::Win32::UI::WindowsAndMessaging::WM_COMMAND;
use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY, WM_NCMOUSELEAVE};
const WM_MOUSELEAVE: u32 = 0x02A3;
use windows::Win32::UI::WindowsAndMessaging::{MsgWaitForMultipleObjectsEx, MWMO_INPUTAVAILABLE};
use windows::Win32::UI::WindowsAndMessaging::{WINDOWPOS, SW_MAXIMIZE, WM_WINDOWPOSCHANGING, WS_MAXIMIZEBOX, WS_MINIMIZE, WS_THICKFRAME};
use windows::Win32::UI::Shell::{ITaskbarList2, TaskbarList};
use windows::Win32::Foundation::WAIT_TIMEOUT;
use windows::Win32::UI::WindowsAndMessaging::{WS_CAPTION, WS_MAXIMIZE, WS_MINIMIZEBOX, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_ENTERMENULOOP, WM_EXITMENULOOP, WM_QUERYENDSESSION, WM_ENDSESSION, WM_SYSCOMMAND, WM_NCLBUTTONDBLCLK, SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE, SIZE_MAXIMIZED, SIZE_RESTORED};
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    DragQueryFileW, FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName,
    ShellExecuteW, FOS_FILEMUSTEXIST, FOS_NOCHANGEDIR, FOS_PATHMUSTEXIST, HDROP, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetCursorPos,
    GetMessageW, GetWindowLongPtrW, GetWindowLongW,
    GetWindowPlacement, GetWindowRect, IsIconic, IsWindowVisible, IsZoomed, KillTimer, LoadCursorW,
    PeekMessageW, PostMessageW, PostQuitMessage,
    RegisterClassExW, SendMessageW, SetCursor, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
    SetWindowLongW, SetWindowPos, SetWindowTextW, ShowWindow, SystemParametersInfoW,
    TranslateMessage, CS_DBLCLKS, GWLP_USERDATA, GWL_EXSTYLE, GWL_STYLE,
    HCURSOR, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTCLOSE, HTLEFT,
    HTMAXBUTTON, HTMINBUTTON, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, HWND_NOTOPMOST, HWND_TOP,
    HWND_TOPMOST, IDC_ARROW, MINMAXINFO, MSG, NCCALCSIZE_PARAMS, PM_REMOVE, QS_ALLINPUT,
    SM_CXFRAME, SM_CXPADDEDBORDER, SM_CYFRAME, SPI_GETCLIENTAREAANIMATION, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOCOPYBITS, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOREDRAW, SWP_NOSIZE,
    SWP_NOZORDER, SW_MINIMIZE,
    SW_RESTORE, SW_SHOW, SW_SHOWNORMAL, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WINDOWPLACEMENT,
    WINDOW_EX_STYLE, WNDCLASS_STYLES, SET_WINDOW_POS_FLAGS,
    WM_ACTIVATE, WM_APP, WM_APPCOMMAND, WM_CANCELMODE, WM_CAPTURECHANGED, WM_CLOSE, WM_COPYDATA,
    WM_DESTROY, WM_DPICHANGED,
    WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONDBLCLK, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_INPUT, WM_MOUSEWHEEL,
    WM_MOVE, WM_NCCALCSIZE, WM_NCHITTEST, WM_NCLBUTTONDOWN, WM_NCLBUTTONUP, WM_NCMOUSEMOVE,
    WM_PAINT, WM_QUIT, WM_RBUTTONDBLCLK, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WM_SETFOCUS,
    WM_SETTINGCHANGE, WM_SIZE, WM_SYSKEYDOWN, WM_TIMER, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN,
    WS_DISABLED, WS_OVERLAPPEDWINDOW, WS_POPUP, WS_VISIBLE,
};

use crate::engine::ffi::{LoadError, MpvApi};
use crate::engine::{EngineError, EngineEvent, MpvEngine, RawVideoFrame};
use crate::music::{MusicEvent, MusicService};
use crate::pipe::{PipeCommand, PipeServer};
use crate::instance;
use crate::registry;
use crate::smtc::{SmtcAction, SmtcService, SmtcUpdate};
use crate::subs::providers::{normalize_iso_lang, normalize_langs};
use crate::subs::{
    pick_suggestion_index, should_suggest_for_video, CachedSearch, SubsEvent, SubsService,
};
use crate::taskbar::{self, Taskbar};
use crate::touchpad::Touchpad;
use crate::ui_api::{
    HitZone, MouseButton, MusicView, OnlineSubs, PaintResult, RecentItem, SearchState, SyncState, Ui, UiData,
    UiEvent, UpdatePhase, UpdateView,
};
use crate::ui_host::UiHost;
use crate::update::{AfterUpdateState, UpdateEvent, UpdateService};

pub const MAIN_WINDOW_CLASS: &str = "RustVideoPlayerMainWindow";
const VIDEO_WINDOW_CLASS: &str = "RustVideoPlayerVideoChild";
pub const COPYDATA_OPEN_PATH: usize = 0x5256_5031; // "RVP1"
/// A sound file for the open film; answered with 1 when the film takes it.
pub const COPYDATA_OFFER_SOUND: usize = 0x5256_5032;

const WM_APP_MPV_WAKEUP: u32 = WM_APP + 1;
const WM_APP_SCAN_READY: u32 = WM_APP + 2;
const WM_APP_PIPE_REQ: u32 = WM_APP + 3;
const WM_APP_RUN_COMMANDS: u32 = WM_APP + 4;
/// Re-read client size and DPI after a WM_SIZE / WM_MOVE / WM_DPICHANGED arrived while `App` was borrowed
/// (ShowWindow/SetWindowPos called from inside a command re-enter the window proc synchronously).
const WM_APP_RESYNC: u32 = WM_APP + 5;
const WM_APP_SUBS_EVENT: u32 = WM_APP + 6;
const WM_APP_UPDATE_EVENT: u32 = WM_APP + 7;
const WM_APP_MUSIC_EVENT: u32 = WM_APP + 8;
const WM_APP_SMTC_EVENT: u32 = WM_APP + 9;
/// The other window (films or music) saved settings.
const WM_APP_SETTINGS: u32 = WM_APP + 10;
/// The wheel over our taskbar button, in notches.
pub const WM_APP_TASKBAR_WHEEL: u32 = WM_APP + 11;
/// Ask DWM to re-request the iconic thumbnail when the previous request arrived during an App borrow.
const WM_APP_INVALIDATE_THUMB: u32 = WM_APP + 12;
const WM_DWMSENDICONICTHUMBNAIL: u32 = 0x0323;
const WM_DWMSENDICONICLIVEPREVIEWBITMAP: u32 = 0x0326;
const WM_XBUTTONDOWN: u32 = 0x020B;
const WM_XBUTTONUP: u32 = 0x020C;
const WM_XBUTTONDBLCLK: u32 = 0x020D;

const TIMER_UI_WAKE: usize = 1;
/// Once after the maximize animation: drop the frame styles, the sign of real full screen for other programs.
const TIMER_SETTLE: usize = 9;
/// Keeps UI frames going inside the modal loops of a resize/move drag or the system menu (only while one runs).
const TIMER_MODAL_FRAME: usize = 2;
/// One-shot: write settings.json 1 s after the last change.
const TIMER_SETTINGS_SAVE: usize = 3;
/// One-shot: write volumes.json 1 s after the last per-video volume drag.
const TIMER_VOLUME_SAVE: usize = 4;
/// Periodic (~30 fps): invalidate DWM iconic thumbnail while the taskbar volume card is shown minimized.
const TIMER_ICONIC_THUMB: usize = 5;
const ICONIC_THUMB_MS: u32 = 33;
/// Minimum interval between `screenshot-raw` captures for the minimized iconic preview.
const ICONIC_FRAME_TTL_SECS: f64 = 0.5;

const MIN_WIDTH_DIP: f32 = 480.0;
const MIN_HEIGHT_DIP: f32 = 270.0;
const DEFAULT_WIDTH_DIP: f32 = 960.0;
const DEFAULT_HEIGHT_DIP: f32 = 540.0;
/// Music starts in the narrowest window, high enough for the cover, the sound picture and the bar.
const MUSIC_SIZE_DIP: (f32, f32) = (MIN_WIDTH_DIP, 600.0);
const MAX_RECENTS: usize = 6;

// Win32 WM_APPCOMMAND media key identifiers.
const APPCMD_BROWSER_BACKWARD: u16 = 1;
const APPCMD_BROWSER_FORWARD: u16 = 2;
const APPCMD_MEDIA_NEXTTRACK: u16 = 11;
const APPCMD_MEDIA_PREVIOUSTRACK: u16 = 12;
const APPCMD_MEDIA_STOP: u16 = 13;
const APPCMD_MEDIA_PLAY_PAUSE: u16 = 14;
const APPCMD_MEDIA_PLAY: u16 = 46;
const APPCMD_MEDIA_PAUSE: u16 = 47;

struct MonotonicClock {
    freq: f64,
    start: i64,
}

impl MonotonicClock {
    fn new() -> Self {
        let mut freq: i64 = 1;
        let mut start: i64 = 0;
        unsafe {
            let _ = QueryPerformanceFrequency(&mut freq);
            let _ = QueryPerformanceCounter(&mut start);
        }
        Self {
            freq: (freq.max(1)) as f64,
            start,
        }
    }

    fn now_secs(&self) -> f64 {
        let mut cur: i64 = 0;
        unsafe {
            let _ = QueryPerformanceCounter(&mut cur);
        }
        (cur - self.start) as f64 / self.freq
    }
}

#[derive(Clone, Copy)]
struct SavedWindowState {
    style: i32,
    ex_style: i32,
    rect: RECT,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SleepInhibit {
    Off,
    SystemOnly,
    DisplayAndSystem,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenNav {
    External,
    ManualPick,
    Stepped,
}

struct ScanResult {
    serial: u64,
    opened_path: PathBuf,
    entries: Vec<PathBuf>,
    subtitles: Vec<(DiscoveredSubtitle, PreparedSubtitle)>,
    audio: Vec<(PathBuf, Option<String>)>,
    lrc: Option<LrcTrack>,
}

struct App {
    hwnd: HWND,
    /// This process is the music window, not the film window.
    music_window: bool,
    /// The file went to the window of the other kind.
    handed_off: bool,
    taskbar: Taskbar,
    iconic_bitmap: bool,
    iconic_schedule: IconicThumbSchedule,
    iconic_snapshot: IconicSnapshot,
    iconic_frame: IconicFrameCache<RawVideoFrame>,
    video_hwnd: HWND,
    hidden: bool,
    clock: MonotonicClock,
    arrow_cursor: HCURSOR,

    ui: Box<dyn Ui>,
    ui_host: Option<UiHost>,
    engine: Option<MpvEngine>,
    pipe: Option<PipeServer>,

    state: PlayerState,
    keymap: Keymap,
    settings_store: SettingsStore,
    resume_store: ResumeStore,
    volume_store: VolumeStore,
    look_store: LookStore,
    periodic_saver: PeriodicSaver,
    playlist: FolderPlaylist,
    play_order: MusicPlayOrder,
    playlist_orders: PlaylistOrderStore,
    playlist_titles_cache: Vec<String>,
    data_root: PathBuf,

    current_file: Option<PathBuf>,
    current_file_size: u64,
    recents_cache: Vec<RecentItem>,
    next_title_cache: Option<String>,
    prev_title_cache: Option<String>,
    resumed_at: Option<f64>,
    open_serial: u64,
    pending_fit_to_video: bool,

    system_dark: bool,
    reduced_motion: bool,
    window_focused: bool,
    /// Online subtitles view state (search results, sync progress).
    online: OnlineSubs,
    subs: SubsService,
    /// Built-in updates view state and worker service.
    update_view: UpdateView,
    update: UpdateService,
    update_installing: bool,
    file_loaded_for_open: bool,
    scan_done_for_open: bool,
    suggestion_checked_for_open: bool,
    manual_search_started_for_open: bool,
    discovered_sub_langs: Vec<Option<String>>,
    last_normal_rect: RECT,
    saved_fullscreen: Option<SavedWindowState>,

    mouse_tracking_client: bool,
    mouse_tracking_nc: bool,
    pressed_nc_button: Option<u32>,
    last_paint: PaintResult,
    dirty: bool,
    wake_timer_target: Option<f64>,
    sleep_inhibit: SleepInhibit,
    quit_requested: bool,

    scan_queue: Arc<Mutex<VecDeque<ScanResult>>>,
    /// External subtitles found by the scan that mpv did not accept yet (it was between two files).
    pending_subs: Vec<(DiscoveredSubtitle, PreparedSubtitle)>,
    explicit_sub_for_open: Option<PathBuf>,
    pending_audio: Vec<(PathBuf, Option<String>)>,
    /// Online results of this film that are on the disk already.
    downloaded: std::collections::HashMap<String, PathBuf>,
    /// Lines the UI draws: bottom, top.
    sub_text: [String; 2],
    music: MusicView,
    music_svc: MusicService,
    smtc: SmtcService,
    touchpad: Touchpad,
    music_folder_serial: u64,
    music_folder_key: Option<String>,
    music_tags_cache: HashMap<String, TrackInfo>,
    music_tags_dispatched: HashSet<String>,
    lrc: Option<LrcTrack>,
    music_last_dir_prev: bool,
    music_error_before_scan: bool,
    modal_depth: u32,
    in_sizemove: bool,
    pending_resize: Option<(u32, u32)>,
    last_live_resize: f64,
    settings_dirty: bool,
    volume_dirty: bool,
    pending_commands: VecDeque<Command>,
    ole_drop_registered: bool,
}

enum DiskJob {
    Write(PathBuf, Vec<u8>),
    /// Post a message to the window after the writes before it.
    Post(isize, u32),
    Flush(mpsc::SyncSender<()>),
}

static DISK: OnceLock<mpsc::Sender<DiskJob>> = OnceLock::new();
/// Settings on their way to the disk.
static SETTINGS_QUEUED: AtomicU32 = AtomicU32::new(0);

/// One background thread writes settings, resume points and playlist orders, in order.
/// A flushed write takes 10 to 40 ms, too long for the UI thread (it ran on every pause).
fn disk_job(job: DiskJob) {
    let tx = DISK.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<DiskJob>();
        let _ = thread::Builder::new().name("rvp-disk".into()).spawn(move || {
            for job in rx {
                match job {
                    DiskJob::Write(path, bytes) => {
                        let saved = shared::save(&path, &bytes).unwrap_or(false);
                        if path.file_name().is_some_and(|n| n == SETTINGS_FILE_NAME) {
                            SETTINGS_QUEUED.fetch_sub(1, Ordering::AcqRel);
                            if saved {
                                instance::post_to_other(WM_APP_SETTINGS);
                            }
                        }
                    }
                    DiskJob::Post(hwnd, msg) => unsafe {
                        let _ = PostMessageW(Some(HWND(hwnd as *mut c_void)), msg, WPARAM(0), LPARAM(0));
                    },
                    DiskJob::Flush(done) => {
                        let _ = done.send(());
                    }
                }
            }
        });
        tx
    });
    let _ = tx.send(job);
}

/// Wait until everything handed to the disk thread is written (before exit or an update).
pub fn finish_disk_writes() {
    if DISK.get().is_some() {
        let (tx, rx) = mpsc::sync_channel(1);
        disk_job(DiskJob::Flush(tx));
        let _ = rx.recv_timeout(std::time::Duration::from_secs(3));
    }
}

impl App {
    fn save_settings_now(&mut self) {
        if let Ok(bytes) = self.settings_store.serialize_bytes() {
            SETTINGS_QUEUED.fetch_add(1, Ordering::AcqRel);
            disk_job(DiskJob::Write(self.settings_store.path().to_path_buf(), bytes));
        }
    }

    /// Takes over what the other window changed in the settings (theme, subtitles, volume of new films...).
    fn take_shared_settings(&mut self) {
        self.flush_settings();
        if SETTINGS_QUEUED.load(Ordering::Acquire) > 0 {
            // Our own change goes to the disk first.
            disk_job(DiskJob::Post(self.hwnd.0 as isize, WM_APP_SETTINGS));
        } else if let Some(next) = self.settings_store.changed_elsewhere(self.music_window) {
            self.apply_updated_settings(next);
        }
    }

    /// This process owns the only window. Updates replace the exe, so they wait for that.
    fn alone(&self) -> bool {
        !instance::joined() || instance::find(!self.music_window).is_none()
    }

    /// An empty window takes a file of the other kind: it becomes that window, with its own place, size and icon.
    fn become_kind(&mut self, music: bool) {
        if unsafe { IsWindowVisible(self.hwnd).as_bool() } {
            self.save_window_bounds();
        }
        self.music_window = music;
        instance::mark(self.hwnd, music);
        taskbar::set_identity(self.hwnd, music);
        if self.state.fullscreen || unsafe { IsZoomed(self.hwnd).as_bool() || IsIconic(self.hwnd).as_bool() } {
            return;
        }
        let (r, _) = compute_initial_window_rect(self.settings_store.get().bounds(music), music);
        unsafe {
            let _ = SetWindowPos(self.hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        self.last_normal_rect = r;
        self.sync_client_size();
    }

    fn is_sound_of_open_film(&self, path: &Path) -> bool {
        let stem = |p: &Path| p.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
        is_audio_path(path) && !self.state.music && self.current_file.as_deref().is_some_and(|film| stem(path).starts_with(&stem(film)))
    }

    fn save_resume_now(&mut self) {
        if let Ok(Some(bytes)) = self.resume_store.take_dirty_bytes() {
            disk_job(DiskJob::Write(self.resume_store.path().to_path_buf(), bytes));
        }
    }

    fn save_volumes_now(&mut self) {
        if let Ok(Some(bytes)) = self.volume_store.take_dirty_bytes() {
            disk_job(DiskJob::Write(self.volume_store.path().to_path_buf(), bytes));
        }
        if let Ok(Some(bytes)) = self.look_store.take_dirty_bytes() {
            disk_job(DiskJob::Write(self.look_store.path().to_path_buf(), bytes));
        }
    }

    /// Picture size and speed of the open film were changed: they belong to this film.
    fn remember_look(&mut self) {
        let (false, Some(film)) = (self.state.music, self.current_file.as_deref()) else { return };
        let look = FilmLook {
            fit: self.settings_store.get().video_fit.clone(),
            zoom: self.state.video_zoom,
            width: self.state.video_scale_x,
            height: self.state.video_scale_y,
            speed: self.state.speed,
        };
        if self.look_store.record(film, look) {
            self.schedule_volume_save();
        }
    }

    /// Shows the picture and plays as `look` says. Nothing is remembered here.
    fn apply_look(&mut self, look: &FilmLook) {
        if self.settings_store.get().video_fit != look.fit {
            let mut s = self.settings_store.get().clone();
            s.video_fit = look.fit.clone();
            self.settings_store.replace(s);
            self.save_settings_now();
            if let Some(ref mut eng) = self.engine {
                eng.apply_settings(self.settings_store.get());
            }
        }
        (self.state.video_zoom, self.state.video_scale_x, self.state.video_scale_y) = (look.zoom, look.width, look.height);
        self.state.speed = look.speed;
        let view = self.ui_host.as_ref().map(|h| h.size_px());
        if let Some(ref mut eng) = self.engine {
            if let Some((w, h)) = view {
                eng.set_view(w, h);
            }
            eng.set_video_transform(look.zoom, look.width, look.height);
            eng.set_speed(look.speed);
        }
    }

    fn schedule_volume_save(&mut self) {
        self.volume_dirty = true;
        unsafe {
            let _ = SetTimer(Some(self.hwnd), TIMER_VOLUME_SAVE, 1000, None);
        }
    }

    fn flush_volumes(&mut self) {
        if self.volume_dirty {
            self.volume_dirty = false;
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_VOLUME_SAVE);
            }
        }
        self.save_volumes_now();
    }

    fn dpi(&self) -> f32 {
        let d = unsafe { GetDpiForWindow(self.hwnd) };
        if d == 0 { 96.0 } else { d as f32 }
    }

    fn px_to_dip(&self, px: i32) -> f32 {
        px as f32 * 96.0 / self.dpi()
    }

    fn is_maximized(&self) -> bool {
        !self.state.fullscreen && unsafe { IsZoomed(self.hwnd).as_bool() }
    }

    fn is_visible(&self) -> bool {
        !self.hidden
            && unsafe { IsWindowVisible(self.hwnd).as_bool() && !IsIconic(self.hwnd).as_bool() }
    }

    fn build_ui_data(&self) -> UiData<'_> {
        UiData {
            settings: self.settings_store.get(),
            keymap: &self.keymap,
            recents: &self.recents_cache,
            next_title: self.next_title_cache.as_deref(),
            prev_title: self.prev_title_cache.as_deref(),
            resumed_at: self.resumed_at,
            open_serial: self.open_serial,
            engine_missing: self.engine.is_none(),
            system_dark: self.system_dark,
            maximized: self.is_maximized(),
            window_focused: self.window_focused,
            reduced_motion: self.reduced_motion,
            online: &self.online,
            playlist: &self.playlist_titles_cache,
            update: &self.update_view,
            sub_text: &self.sub_text,
            music: &self.music,
        }
    }

    fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    fn dispatch_ui_event(&mut self, ev: UiEvent) -> usize {
        let now = self.clock.now_secs();
        let data = UiData {
            settings: self.settings_store.get(),
            keymap: &self.keymap,
            recents: &self.recents_cache,
            next_title: self.next_title_cache.as_deref(),
            prev_title: self.prev_title_cache.as_deref(),
            resumed_at: self.resumed_at,
            open_serial: self.open_serial,
            engine_missing: self.engine.is_none(),
            system_dark: self.system_dark,
            maximized: self.is_maximized(),
            window_focused: self.window_focused,
            reduced_motion: self.reduced_motion,
            online: &self.online,
            playlist: &self.playlist_titles_cache,
            update: &self.update_view,
            sub_text: &self.sub_text,
            music: &self.music,
        };
        let cmds = self.ui.event(ev, &self.state, &data, now);
        let count = cmds.len();
        if count > 0 {
            self.pending_commands.extend(cmds);
            unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_APP_RUN_COMMANDS, WPARAM(0), LPARAM(0));
            }
        }
        self.dirty = true;
        self.taskbar.sync(&self.state, self.system_dark);
        count
    }

    fn rebuild_ui_host(&mut self) {
        let prev = self
            .ui_host
            .as_ref()
            .map(|h| h.size_px())
            .filter(|&(w, h)| w > 1 && h > 1);
        self.ui_host = None; // the old DirectComposition target must go first
        let mut rc = RECT::default();
        let _ = unsafe { GetClientRect(self.hwnd, &mut rc) };
        let (cw, ch) = ((rc.right - rc.left).max(0) as u32, (rc.bottom - rc.top).max(0) as u32);
        let (w, h) = if cw > 0 && ch > 0 {
            (cw, ch)
        } else {
            prev.unwrap_or((1, 1))
        };
        self.ui_host = UiHost::new(self.hwnd, w, h, self.dpi()).ok();
        self.dirty = true;
    }

    fn schedule_settings_save(&mut self) {
        self.settings_dirty = true;
        unsafe {
            let _ = SetTimer(Some(self.hwnd), TIMER_SETTINGS_SAVE, 1000, None);
        }
    }

    fn flush_settings(&mut self) {
        if self.settings_dirty {
            self.settings_dirty = false;
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_SETTINGS_SAVE);
            }
            self.save_settings_now();
        }
    }

    fn notify_state_changed(&mut self) {
        self.sync_smtc(false);
        self.dispatch_ui_event(UiEvent::StateChanged);
        self.sync_iconic_thumbnail_on_state_change();
    }

    fn take_iconic_snapshot(&self) -> IconicSnapshot {
        IconicSnapshot {
            open_serial: self.open_serial,
            has_media: self.state.has_media(),
            paused: self.state.paused,
            eof_reached: self.state.eof_reached,
            music: self.state.music,
            cover_id: self.music.cover.as_ref().map(|c| c.id),
            cover_done: self.music.cover_done,
            title_hash: hash_iconic_title(
                &self.state.title,
                &self.music.track.title,
                &self.music.track.artist,
            ),
        }
    }

    fn sync_iconic_thumbnail_mode(&mut self) {
        let iconic = !self.hidden && unsafe { IsIconic(self.hwnd).as_bool() };
        if iconic == self.iconic_bitmap {
            return;
        }
        self.iconic_bitmap = iconic;
        if iconic {
            self.iconic_snapshot = self.take_iconic_snapshot();
            self.iconic_frame.clear();
            set_dwm_iconic_bitmap(self.hwnd, true);
            let _ = self.sync_iconic_thumbnail_schedule();
        } else {
            let _ = self.sync_iconic_thumbnail_schedule();
            self.iconic_frame.clear();
            set_dwm_iconic_bitmap(self.hwnd, false);
            if let Some(ref mut host) = self.ui_host {
                host.clear_thumb_cache();
            }
            self.dirty = true;
        }
    }

    fn sync_iconic_thumbnail_schedule(&mut self) -> IconicThumbStep {
        let was_running = self.iconic_schedule.is_running();
        let active = self.iconic_bitmap && self.ui.taskbar_vol_active(self.clock.now_secs());
        let step = self.iconic_schedule.update(self.iconic_bitmap, active);
        if step.timer_on && !was_running {
            unsafe {
                let _ = SetTimer(Some(self.hwnd), TIMER_ICONIC_THUMB, ICONIC_THUMB_MS, None);
            }
        } else if !step.timer_on && was_running {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_ICONIC_THUMB);
            }
        }
        if step.invalidate {
            invalidate_iconic_bitmaps(self.hwnd);
        }
        step
    }

    fn sync_iconic_thumbnail_on_state_change(&mut self) {
        if !self.iconic_bitmap {
            return;
        }
        let step = self.sync_iconic_thumbnail_schedule();
        let snap = self.take_iconic_snapshot();
        if snap != self.iconic_snapshot {
            if snap.open_serial != self.iconic_snapshot.open_serial || !snap.has_media || snap.music {
                self.iconic_frame.clear();
            }
            self.iconic_snapshot = snap;
            if !step.invalidate {
                invalidate_iconic_bitmaps(self.hwnd);
            }
        }
    }

    fn iconic_source_size_px(&self) -> (u32, u32) {
        if let Some(ref host) = self.ui_host {
            let (w, h) = host.size_px();
            if w > 1 && h > 1 {
                return (w, h);
            }
        }
        let r = self.last_normal_rect;
        let rw = (r.right - r.left).max(0) as u32;
        let rh = (r.bottom - r.top).max(0) as u32;
        if rw > 0 && rh > 0 {
            return (rw, rh);
        }
        let (dw, dh) = if self.music_window {
            MUSIC_SIZE_DIP
        } else {
            (DEFAULT_WIDTH_DIP, DEFAULT_HEIGHT_DIP)
        };
        (dw.round() as u32, dh.round() as u32)
    }

    fn render_iconic_dib(&mut self, out_w: u32, out_h: u32) -> Option<HBITMAP> {
        if !self.iconic_bitmap {
            return None;
        }
        let now = self.clock.now_secs();
        let bg_rgb = crate::ui::stage_rgb(&self.settings_store.get().theme_id, self.system_dark);
        let want_video = self.state.has_media() && !self.state.music && !self.music_window;
        if want_video {
            if !self.iconic_frame.is_fresh(self.open_serial, now) {
                let captured = self.engine.as_ref().and_then(MpvEngine::screenshot_raw);
                self.iconic_frame.store(self.open_serial, now, captured);
            }
        } else {
            self.iconic_frame.clear();
        }
        let mut host = self.ui_host.take()?;
        let mut ui = std::mem::replace(&mut self.ui, Box::new(crate::ui_api::NullUi));
        let data = self.build_ui_data();
        let video_frame = self.iconic_frame.current();
        let res = host.render_to_dib(
            out_w,
            out_h,
            bg_rgb,
            video_frame,
            ui.as_mut(),
            &self.state,
            data,
            now,
        );
        self.ui = ui;
        self.ui_host = Some(host);
        res.ok()
    }

    fn send_iconic_thumbnail(&mut self, lparam: isize) {
        let (src_w, src_h) = self.iconic_source_size_px();
        let Some((tw, th)) = fit_iconic_thumbnail(src_w, src_h, lparam) else {
            return;
        };
        if let Some(hbmp) = self.render_iconic_dib(tw, th) {
            unsafe {
                let _ = DwmSetIconicThumbnail(self.hwnd, hbmp, 0);
                let _ = DeleteObject(hbmp.into());
            }
        }
    }

    fn send_iconic_live_preview(&mut self) {
        let (w, h) = self.iconic_source_size_px();
        if w == 0 || h == 0 {
            return;
        }
        if let Some(hbmp) = self.render_iconic_dib(w, h) {
            unsafe {
                let _ = DwmSetIconicLivePreviewBitmap(self.hwnd, hbmp, None, 0);
                let _ = DeleteObject(hbmp.into());
            }
        }
    }

    fn sync_smtc(&mut self, force_timeline: bool) {
        if !self.state.has_media() {
            self.smtc.clear();
            return;
        }
        let (title, artist, album, cover) = if self.state.music {
            let t = if !self.music.track.title.is_empty() {
                self.music.track.title.clone()
            } else {
                self.state.title.clone()
            };
            (
                t,
                self.music.track.artist.clone(),
                self.music.track.album.clone(),
                self.music.cover.clone(),
            )
        } else {
            (self.state.title.clone(), String::new(), String::new(), None)
        };
        self.smtc.sync(
            SmtcUpdate {
                music: self.state.music,
                title,
                artist,
                album,
                cover,
                playing: self.state.is_playing(),
                has_next: self.state.has_next,
                has_prev: self.state.has_prev,
                position: self.state.position,
                duration: self.state.duration,
            },
            force_timeline,
        );
    }

    fn handle_smtc_events(&mut self) {
        let actions = self.smtc.drain_actions();
        if actions.is_empty() {
            return;
        }
        for act in actions {
            let cmd = match act {
                SmtcAction::Play => Command::SetPaused { paused: false },
                SmtcAction::Pause => Command::SetPaused { paused: true },
                SmtcAction::Next => Command::Next,
                SmtcAction::Prev => Command::Prev,
                SmtcAction::Stop => Command::CloseVideo,
                SmtcAction::Seek(seconds) => Command::SeekAbs {
                    seconds,
                    mode: SeekMode::Exact,
                },
            };
            self.execute_command_inner(cmd);
        }
    }

    fn paint_now(&mut self, vsync: bool) {
        self.dirty = false;
        if !self.is_visible() {
            return;
        }
        let Some(mut host) = self.ui_host.take() else {
            return;
        };
        let now = self.clock.now_secs();
        let mut ui = std::mem::replace(&mut self.ui, Box::new(crate::ui_api::NullUi));
        let data = self.build_ui_data();
        let res = host.render_frame(ui.as_mut(), &self.state, data, now, vsync);
        self.ui = ui;
        self.ui_host = Some(host);

        if res.is_err() {
            // Device lost (driver update, GPU reset) or a failed present: build the surface again.
            self.rebuild_ui_host();
            return;
        }
        if let Ok(paint_res) = res {
            let prev_hide = self.last_paint.hide_cursor;
            self.last_paint = paint_res;
            if prev_hide != paint_res.hide_cursor {
                self.sync_cursor_visibility();
            }
            self.sync_wake_timer(paint_res.wake_at, now);
            if paint_res.tick {
                self.dispatch_ui_event(UiEvent::Tick);
            }
        }
    }

    fn sync_wake_timer(&mut self, wake_at: Option<f64>, now: f64) {
        match wake_at {
            Some(target) => {
                // Keep the already-armed timer if it will fire at or before `target` (within 5 ms)
                // and is either matching `target` or due within 50 ms, so 90-360 Hz VSync paints
                // never starve WM_TIMER by resetting it every frame.
                if let Some(armed) = self.wake_timer_target {
                    if armed <= target + 0.005 && (armed >= target - 0.005 || armed <= now + 0.050) {
                        return;
                    }
                }
                let delay_ms = ((target - now).max(0.001) * 1000.0)
                    .ceil()
                    .clamp(1.0, 3_600_000.0) as u32;
                unsafe {
                    let _ = SetTimer(Some(self.hwnd), TIMER_UI_WAKE, delay_ms, None);
                }
                self.wake_timer_target = Some(target);
            }
            None => {
                if self.wake_timer_target.is_some() {
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), TIMER_UI_WAKE);
                    }
                    self.wake_timer_target = None;
                }
            }
        }
    }

    fn sync_cursor_visibility(&self) {
        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt) }.is_err() {
            return;
        }
        unsafe {
            let _ = ScreenToClient(self.hwnd, &mut pt);
        }
        let mut rc = RECT::default();
        if unsafe { GetClientRect(self.hwnd, &mut rc) }.is_err() {
            return;
        }
        if pt.x >= rc.left && pt.x < rc.right && pt.y >= rc.top && pt.y < rc.bottom {
            unsafe {
                if self.last_paint.hide_cursor {
                    SetCursor(None);
                } else {
                    SetCursor(Some(self.arrow_cursor));
                }
            }
        }
    }

    fn update_sleep_inhibition(&mut self) {
        let want = if !self.state.is_playing() {
            SleepInhibit::Off
        } else if self.state.music {
            SleepInhibit::SystemOnly
        } else {
            SleepInhibit::DisplayAndSystem
        };
        if want != self.sleep_inhibit {
            self.sleep_inhibit = want;
            let flags = match want {
                SleepInhibit::Off => ES_CONTINUOUS,
                SleepInhibit::SystemOnly => ES_CONTINUOUS | ES_SYSTEM_REQUIRED,
                SleepInhibit::DisplayAndSystem => {
                    ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED
                }
            };
            unsafe {
                SetThreadExecutionState(flags);
            }
        }
    }

    fn update_window_title(&self) {
        let title = if self.state.title.is_empty() {
            "RPlayer".to_string()
        } else {
            format!("{} - RPlayer", self.state.title)
        };
        let wide = to_wide_null(&title);
        unsafe {
            let _ = SetWindowTextW(self.hwnd, PCWSTR(wide.as_ptr()));
        }
    }

    fn rebuild_recents(&mut self) {
        let candidates: Vec<(PathBuf, f64, f64)> = self
            .resume_store
            .recent_entries_newest_first()
            .into_iter()
            .map(|e| (PathBuf::from(&e.display_path), e.position, e.duration))
            .collect();

        let mut kept = Vec::with_capacity(MAX_RECENTS);
        let mut missing = Vec::new();

        for (path, position, duration) in candidates {
            if kept.len() >= MAX_RECENTS {
                break;
            }
            if is_audio_path(&path) && duration < MUSIC_RESUME_MIN_DURATION {
                continue;
            }
            // A network drive that is gone answers after many seconds: trust the list there.
            if crate::engine::is_network_path(&path) || path.is_file() {
                let title = display_title(&path);
                let folder = path
                    .parent()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_string();
                kept.push(RecentItem {
                    path,
                    title,
                    folder,
                    position,
                    duration,
                });
            } else {
                missing.push(path);
            }
        }

        if !missing.is_empty() {
            for p in missing {
                self.resume_store.remove_by_path(&p);
            }
            self.save_resume_now();
        }
        self.recents_cache = kept;
    }

    fn save_current_resume(&mut self, flush_disk: bool) {
        if !self.settings_store.get().remember_position || self.state.eof_reached {
            return;
        }
        let Some(ref path) = self.current_file else {
            return;
        };
        if self.current_file_size == 0 || self.state.duration <= 0.0 {
            return;
        }
        if self.state.music && self.state.duration < MUSIC_RESUME_MIN_DURATION {
            return;
        }
        self.resume_store.record(
            path,
            self.current_file_size,
            self.state.position,
            self.state.duration,
        );
        if flush_disk {
            self.save_resume_now();
            self.rebuild_recents();
        }
    }

    fn open_file(&mut self, input_path: PathBuf) {
        if is_subtitle_path(&input_path) {
            if self.current_file.is_some() {
                let _ = self.add_sub_file_in(SubSlot::Bottom, input_path);
                return;
            }
            if let Some(video) = matching_video_for_subtitle(&input_path) {
                self.open_file_with_opts(video, None, false, false);
                let cache_dir = subtitle_cache_dir(&self.data_root);
                if let Ok(prep) = prepare_utf8_subtitle_file(&input_path, &cache_dir) {
                    let sub_stem = input_path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                    let video_stem = self
                        .current_file
                        .as_deref()
                        .and_then(|p| p.file_stem())
                        .and_then(|s| s.to_str())
                        .unwrap_or("");
                    let language = detect_language_from_filename(sub_stem, video_stem);
                    let title = input_path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .to_string();
                    let disc = DiscoveredSubtitle {
                        path: input_path.clone(),
                        language,
                        title,
                        is_exact_match: true,
                    };
                    self.explicit_sub_for_open = Some(input_path);
                    self.pending_subs.insert(0, (disc, prep));
                }
                return;
            }
            self.state.error = Some("No matching video found next to this subtitle.".into());
            self.notify_state_changed();
            return;
        }
        // `Film.fa.mka` opened over `Film.mkv` is its sound track; every other song simply plays.
        if self.is_sound_of_open_film(&input_path) {
            let _ = self.add_audio_file(input_path);
            return;
        }
        self.open_file_internal(input_path, None, false, false, OpenNav::ManualPick);
    }

    fn open_file_with_opts(
        &mut self,
        input_path: PathBuf,
        start_override: Option<f64>,
        start_paused: bool,
        from_after_update: bool,
    ) {
        self.open_file_internal(
            input_path,
            start_override,
            start_paused,
            from_after_update,
            OpenNav::External,
        );
    }

    fn open_file_internal(
        &mut self,
        input_path: PathBuf,
        start_override: Option<f64>,
        start_paused: bool,
        from_after_update: bool,
        nav: OpenNav,
    ) {
        // Support dropping or passing a folder: open its first video, or its first song when it has no video.
        let path = if input_path.is_dir() {
            let saved_video = self.playlist_orders.get_order_for(&input_path, false);
            let saved_music = self.playlist_orders.get_order_for(&input_path, true);
            match first_media_in_dir(&input_path, saved_video, saved_music) {
                Some(first) => first,
                None => {
                    self.state.error =
                        Some("No playable video or music files found in this folder.".into());
                    self.notify_state_changed();
                    return;
                }
            }
        } else {
            input_path
        };

        let is_music = is_audio_path(&path);
        if is_music != self.music_window {
            if instance::joined() && (self.current_file.is_some() || !instance::claim(is_music)) {
                instance::open_elsewhere(&path);
                self.handed_off = true;
                return;
            }
            self.become_kind(is_music);
        }

        self.pending_subs.clear();
        self.explicit_sub_for_open = None;
        self.pending_audio.clear();
        self.sub_text = Default::default();
        self.lrc = None;
        self.music_error_before_scan = false;
        if nav != OpenNav::Stepped {
            self.music_last_dir_prev = false;
        }

        if !from_after_update {
            self.save_current_resume(true);
            self.flush_volumes();
        }

        if let Some(parent) = path.parent() {
            let folder_str = parent.to_string_lossy().into_owned();
            if !folder_str.is_empty() {
                self.settings_store.get_mut().last_open_folder = Some(folder_str);
                self.schedule_settings_save();
            }
        }

        let was_music = self.state.music;
        let file_size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let resume_pos = if start_override.is_some() {
            start_override.filter(|p| p.is_finite() && *p > 0.0)
        } else if self.settings_store.get().remember_position && file_size > 0 {
            self.resume_store
                .lookup_for_media(&path, file_size, is_music)
        } else {
            None
        };

        self.open_serial = self.open_serial.wrapping_add(1);
        self.resumed_at = if from_after_update { None } else { resume_pos };
        self.current_file = Some(path.clone());
        self.current_file_size = file_size;
        self.pending_fit_to_video =
            !is_music && !from_after_update && self.settings_store.get().fit_window_to_video;
        self.periodic_saver.reset(self.clock.now_secs());
        self.file_loaded_for_open = false;
        self.scan_done_for_open = false;
        self.suggestion_checked_for_open = false;
        self.manual_search_started_for_open = false;
        self.discovered_sub_langs.clear();
        self.reset_online_for_open();

        let title = display_title(&path);
        self.state
            .reset_for_new_file(path.to_string_lossy().into_owned(), title);
        self.state.music = is_music;
        self.state.position = resume_pos.unwrap_or(0.0);
        self.state.sub_delay = 0.0;
        self.state.sub_delay_top = 0.0;
        self.state.paused = start_paused;
        if is_music {
            let new_folder_key = path.parent().map(normalize_path_key);
            let same_music_folder = was_music && new_folder_key == self.music_folder_key;
            if !same_music_folder {
                self.music_folder_serial = self.music_folder_serial.wrapping_add(1);
                self.music_folder_key = new_folder_key;
                self.music_tags_cache.clear();
                self.music_tags_dispatched.clear();
                self.music_svc.cancel_playlist_tags();
            }
            let spectrum = self
                .music_svc
                .start_song(self.open_serial, path.clone(), resume_pos);
            let initial_track = self
                .music_tags_cache
                .get(&normalize_path_key(&path))
                .cloned()
                .unwrap_or_else(|| fallback_track_info(&path));
            let kept_tracks = if same_music_folder {
                std::mem::take(&mut self.music.tracks)
            } else {
                Vec::new()
            };
            self.music = MusicView {
                serial: self.open_serial,
                track: initial_track,
                cover: None,
                cover_done: false,
                spectrum: Some(spectrum),
                tracks: kept_tracks,
            };
            // Songs share one speed; the speed of a film is not theirs.
            if !was_music {
                let fit = self.settings_store.get().video_fit.clone();
                self.apply_look(&FilmLook { fit, ..FilmLook::default() });
            }
        } else {
            self.music_svc.cancel_song();
            self.music_svc.cancel_playlist_tags();
            self.music_folder_serial = self.music_folder_serial.wrapping_add(1);
            self.music_folder_key = None;
            self.music_tags_cache.clear();
            self.music_tags_dispatched.clear();
            self.music = MusicView::default();
            self.play_order.reset();
            let look = self.look_store.lookup(&path);
            self.apply_look(&look);
        }
        let target_vol = if is_music {
            self.settings_store.get().music_volume
        } else {
            self.volume_store
                .lookup(&path)
                .unwrap_or_else(|| self.settings_store.get().volume)
        };
        self.state.volume = target_vol;
        if let Some(ref mut engine) = self.engine {
            engine.set_volume(target_vol);
        }

        if self.playlist.is_scanned() && self.playlist.same_folder(&path) {
            let _ = self.playlist.set_current(&path);
            if is_music {
                if nav == OpenNav::ManualPick {
                    if let Some(idx) = self.playlist.current_index() {
                        self.play_order.on_manual_pick(self.playlist.items(), idx);
                    }
                } else if !was_music {
                    self.play_order
                        .sync_playlist(self.playlist.items(), self.playlist.current_index());
                }
            }
            self.sync_playlist_state();
        } else {
            self.playlist = FolderPlaylist::from_placeholder(path.clone());
            if is_music {
                self.play_order
                    .sync_playlist(self.playlist.items(), self.playlist.current_index());
            }
            self.rebuild_playlist_titles();
            self.sync_playlist_state();
        }
        self.sync_music_loop_file();

        if let Some(ref mut engine) = self.engine {
            if let Err(err_msg) = engine.open_file(&path, resume_pos, start_paused) {
                self.state.loading = false;
                self.state.error = Some(err_msg);
            }
        } else {
            self.state.loading = false;
            self.state.error = Some(
                "Playback engine (libmpv-2.dll) was not found next to the application.".into(),
            );
        }

        self.update_window_title();
        self.update_sleep_inhibition();
        self.notify_state_changed();

        // Spawn non-blocking background scan for folder playlist + external subtitles / LRC lyrics.
        let serial = self.open_serial;
        let scan_path = path;
        let cache_dir = subtitle_cache_dir(&self.data_root);
        let queue = Arc::clone(&self.scan_queue);
        let hwnd_raw = self.hwnd.0 as isize;
        let _ = thread::Builder::new()
            .name("rvp-scan".into())
            .spawn(move || {
                let entries = FolderPlaylist::scan_folder_entries(&scan_path);
                let (prepared, audio, lrc) = if is_music {
                    (
                        Vec::new(),
                        Vec::new(),
                        LrcTrack::load_beside_audio(&scan_path),
                    )
                } else {
                    let discovered = discover_external_subtitles(&scan_path);
                    let audio = discover_external_audio(&scan_path);
                    let mut prepared = Vec::with_capacity(discovered.len());
                    for sub in discovered {
                        if let Ok(prep) = prepare_utf8_subtitle_file(&sub.path, &cache_dir) {
                            prepared.push((sub, prep));
                        }
                    }
                    (prepared, audio, None)
                };
                {
                    let mut guard = match queue.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    guard.push_back(ScanResult {
                        serial,
                        opened_path: scan_path,
                        entries,
                        subtitles: prepared,
                        audio,
                        lrc,
                    });
                }
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(hwnd_raw as *mut c_void)),
                        WM_APP_SCAN_READY,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            });
    }

    fn close_video(&mut self) {
        self.open_serial = self.open_serial.wrapping_add(1);
        self.pending_subs.clear();
        self.explicit_sub_for_open = None;
        self.pending_audio.clear();
        self.sub_text = Default::default();
        self.lrc = None;
        self.music_svc.cancel_song();
        self.music_svc.cancel_playlist_tags();
        self.smtc.clear();
        self.music_folder_serial = self.music_folder_serial.wrapping_add(1);
        self.music_folder_key = None;
        self.music_tags_cache.clear();
        self.music_tags_dispatched.clear();
        self.music = MusicView::default();
        self.music_last_dir_prev = false;
        self.music_error_before_scan = false;
        self.play_order.reset();
        self.save_current_resume(true);
        self.flush_volumes();
        let default_vol = self.settings_store.get().volume;
        self.state.volume = default_vol;
        self.apply_look(&FilmLook::default());
        if let Some(ref mut engine) = self.engine {
            engine.set_volume(default_vol);
            engine.stop();
        }
        self.current_file = None;
        self.current_file_size = 0;
        self.resumed_at = None;
        self.pending_fit_to_video = false;
        self.file_loaded_for_open = false;
        self.scan_done_for_open = false;
        self.suggestion_checked_for_open = false;
        self.manual_search_started_for_open = false;
        self.discovered_sub_langs.clear();
        self.reset_online_for_open();
        self.playlist = FolderPlaylist::default();
        self.playlist_titles_cache.clear();
        self.next_title_cache = None;
        self.prev_title_cache = None;

        self.state.path = None;
        self.state.title.clear();
        self.state.duration = 0.0;
        self.state.position = 0.0;
        self.state.paused = true;
        self.state.loading = false;
        self.state.buffering = false;
        self.state.eof_reached = false;
        self.state.sub_delay = 0.0;
        self.state.sub_delay_top = 0.0;
        self.state.audio_tracks.clear();
        self.state.subtitle_tracks.clear();
        self.state.video_size = None;
        self.state.error = None;
        self.state.playlist_index = None;
        self.state.playlist_count = 0;
        self.state.playlist_moved = false;
        self.state.has_prev = false;
        self.state.has_next = false;
        self.state.music = false;

        self.update_window_title();
        self.update_sleep_inhibition();
        self.rebuild_recents();
        self.notify_state_changed();
    }

    fn rebuild_playlist_titles(&mut self) {
        self.playlist_titles_cache = self
            .playlist
            .items()
            .iter()
            .map(|p| display_title(p))
            .collect();
    }

    fn rebuild_music_playlist_tracks(&mut self) {
        if !self.state.music {
            self.music.tracks.clear();
            return;
        }
        let items = self.playlist.items();
        let mut last_loaded = None;
        for (i, p) in items.iter().enumerate() {
            if self.music_tags_cache.contains_key(&normalize_path_key(p)) {
                last_loaded = Some(i);
            }
        }
        let Some(end) = last_loaded else {
            self.music.tracks.clear();
            return;
        };
        self.music.tracks = items[..=end]
            .iter()
            .map(|p| {
                self.music_tags_cache
                    .get(&normalize_path_key(p))
                    .cloned()
                    .unwrap_or_else(|| fallback_track_info(p))
            })
            .collect();
    }

    fn handle_music_events(&mut self) {
        let events = self.music_svc.drain_events();
        if events.is_empty() {
            return;
        }
        let mut changed = false;
        for ev in events {
            match ev {
                MusicEvent::TrackReady { serial, mut track } => {
                    if serial != self.open_serial || !self.state.music {
                        continue;
                    }
                    if track.duration.is_none() && self.state.duration > 0.0 {
                        track.duration = Some(self.state.duration);
                    }
                    self.music.track = track;
                    changed = true;
                }
                MusicEvent::CoverReady { serial, cover } => {
                    if serial != self.open_serial || !self.state.music {
                        continue;
                    }
                    self.music.cover = cover;
                    self.music.cover_done = true;
                    changed = true;
                }
                MusicEvent::PlaylistTagsBatch {
                    folder_serial,
                    items,
                } => {
                    if folder_serial != self.music_folder_serial || !self.state.music {
                        continue;
                    }
                    for (path, info) in items {
                        self.music_tags_cache
                            .insert(normalize_path_key(&path), info);
                    }
                    self.rebuild_music_playlist_tracks();
                    changed = true;
                }
            }
        }
        if changed {
            self.notify_state_changed();
        }
    }

    fn sync_music_loop_file(&mut self) {
        let want = self.state.music
            && (self.state.play_mode == PlayMode::RepeatOne
                || (self.playlist.is_scanned() && self.playlist.len() == 1));
        if let Some(ref mut eng) = self.engine {
            eng.set_loop_file(want);
        }
    }

    fn update_lrc_line(&mut self) -> bool {
        if !self.state.music {
            return false;
        }
        let next = match self.lrc.as_ref() {
            Some(track) => track.line_at(self.state.position - self.state.sub_delay),
            None => "",
        };
        if self.sub_text[0] != next {
            self.sub_text[0].clear();
            self.sub_text[0].push_str(next);
            true
        } else {
            false
        }
    }

    fn sync_playlist_state(&mut self) {
        self.state.playlist_index = self.playlist.current_index();
        self.state.playlist_count = self.playlist.len();
        self.state.playlist_moved = self.playlist.is_moved();
        if self.state.music {
            let items = self.playlist.items();
            let cur = self.playlist.current_index();
            let next_idx = self.play_order.peek_next(items, cur);
            let prev_idx = self.play_order.peek_prev(items, cur);
            self.state.has_next = next_idx.is_some();
            self.state.has_prev = prev_idx.is_some();
            self.next_title_cache = next_idx.and_then(|i| items.get(i)).map(|p| display_title(p));
            self.prev_title_cache = prev_idx.and_then(|i| items.get(i)).map(|p| display_title(p));
        } else {
            self.state.has_prev = self.playlist.has_prev();
            self.state.has_next = self.playlist.has_next();
            self.next_title_cache = self.playlist.next_path().map(display_title);
            self.prev_title_cache = self.playlist.prev_path().map(display_title);
        }
    }

    fn step_music_next(&mut self) {
        let target = self
            .play_order
            .step_next(self.playlist.items(), self.playlist.current_index());
        if let Some(idx) = target {
            if let Some(path) = self.playlist.get(idx).map(Path::to_path_buf) {
                self.music_last_dir_prev = false;
                self.open_file_internal(path, None, false, false, OpenNav::Stepped);
            }
        }
    }

    fn step_music_prev(&mut self) {
        let target = self
            .play_order
            .step_prev(self.playlist.items(), self.playlist.current_index());
        if let Some(idx) = target {
            if let Some(path) = self.playlist.get(idx).map(Path::to_path_buf) {
                self.music_last_dir_prev = true;
                self.open_file_internal(path, None, false, false, OpenNav::Stepped);
            }
        }
    }

    fn advance_music_eof(&mut self) {
        let cur = self.playlist.current_index();
        let target = self.play_order.step_eof(self.playlist.items(), cur);
        let Some(idx) = target else {
            return;
        };
        if Some(idx) == cur {
            self.state.eof_reached = false;
            self.state.paused = false;
            self.state.position = 0.0;
            if let Some(ref mut eng) = self.engine {
                eng.seek_abs(0.0, SeekMode::Exact);
                eng.set_paused(false);
            }
            self.update_lrc_line();
            self.update_sleep_inhibition();
            self.notify_state_changed();
            return;
        }
        if let Some(path) = self.playlist.get(idx).map(Path::to_path_buf) {
            self.music_last_dir_prev = false;
            self.open_file_internal(path, None, false, false, OpenNav::Stepped);
        }
    }

    fn try_skip_broken_music(&mut self) -> bool {
        if !self.state.music {
            return false;
        }
        if !self.playlist.is_scanned() {
            let _ = self.play_order.step_on_error(
                self.playlist.items(),
                self.playlist.current_index(),
                self.music_last_dir_prev,
            );
            self.music_error_before_scan = true;
            return false;
        }
        let target = self.play_order.step_on_error(
            self.playlist.items(),
            self.playlist.current_index(),
            self.music_last_dir_prev,
        );
        if let Some(idx) = target {
            if let Some(path) = self.playlist.get(idx).map(Path::to_path_buf) {
                self.open_file_internal(path, None, false, false, OpenNav::Stepped);
                return true;
            }
        }
        false
    }

    fn handle_scan_ready(&mut self) {
        let items: Vec<ScanResult> = {
            let mut guard = match self.scan_queue.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.drain(..).collect()
        };

        let mut changed = false;
        for res in items {
            if res.serial != self.open_serial || self.current_file.is_none() {
                continue;
            }
            let is_music = is_audio_path(&res.opened_path);
            let saved_order = res
                .opened_path
                .parent()
                .and_then(|dir| self.playlist_orders.get_order_for(dir, is_music))
                .map(|s| s.to_vec());
            self.playlist
                .merge_scan(res.entries, &res.opened_path, saved_order.as_deref());
            if self.state.music {
                self.play_order
                    .sync_playlist(self.playlist.items(), self.playlist.current_index());
                self.sync_music_loop_file();
                self.lrc = res.lrc;
                self.update_lrc_line();
                let mut to_read = Vec::new();
                for p in self.playlist.items() {
                    let key = normalize_path_key(p);
                    if self.music_tags_dispatched.insert(key) {
                        to_read.push(p.clone());
                    }
                }
                if !to_read.is_empty() {
                    self.music_svc
                        .start_playlist_tags(self.music_folder_serial, to_read);
                }
                self.rebuild_music_playlist_tracks();
            }
            self.rebuild_playlist_titles();
            self.sync_playlist_state();
            changed = true;

            if self.music_error_before_scan && self.state.music && self.state.error.is_some() {
                self.music_error_before_scan = false;
                if self.try_skip_broken_music() {
                    return;
                }
            }

            self.discovered_sub_langs = res
                .subtitles
                .iter()
                .map(|(d, _)| d.language.clone())
                .collect();
            for (disc, prep) in res.subtitles {
                let key = normalize_path_key(&prep.original_path);
                let already_pending = self
                    .pending_subs
                    .iter()
                    .any(|(_, p)| normalize_path_key(&p.original_path) == key);
                let already_loaded = self.state.subtitle_tracks.iter().any(|t| {
                    t.external_path
                        .as_deref()
                        .is_some_and(|p| normalize_path_key(Path::new(p)) == key)
                });
                if !already_pending && !already_loaded {
                    self.pending_subs.push((disc, prep));
                }
            }
            self.pending_audio = res.audio;
            self.flush_pending_subs();
            self.scan_done_for_open = true;
            self.maybe_start_quiet_suggestion();
        }

        if changed {
            self.notify_state_changed();
        }
    }

    /// Add the scanned subtitle and sound files. Only once the film is open: before that mpv may refuse a part of
    /// them, and which subtitle the film itself would show is not known yet.
    fn flush_pending_subs(&mut self) {
        if !self.file_loaded_for_open {
            return;
        }
        let audio = std::mem::take(&mut self.pending_audio);
        if let Some(engine) = self.engine.as_mut() {
            for (path, lang) in audio {
                let title = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                if engine.add_external_audio(&path, &title, lang.as_deref(), false).is_err() {
                    self.pending_audio.push((path, lang));
                }
            }
        }
        if self.pending_subs.is_empty() {
            return;
        }
        let explicit_key = self
            .explicit_sub_for_open
            .as_deref()
            .map(normalize_path_key);
        let best = explicit_key
            .as_deref()
            .and_then(|want| {
                self.pending_subs
                    .iter()
                    .find(|(_, p)| normalize_path_key(&p.original_path) == want)
                    .map(|(_, p)| p.load_path.clone())
            })
            .or_else(|| {
                let pref = self.settings_store.get().preferred_sub_langs.clone();
                let shown = self.engine.as_mut().and_then(|e| e.shown_sub_lang());
                choose_external_sub(
                    self.pending_subs.iter().map(|(d, _)| d),
                    &pref,
                    shown.as_ref().map(|l| l.as_deref()),
                )
                .map(|i| self.pending_subs[i].1.load_path.clone())
            });
        let subs = std::mem::take(&mut self.pending_subs);
        let mut failed = Vec::new();
        if let Some(engine) = self.engine.as_mut() {
            for (disc, prep) in subs {
                let select = best.as_deref() == Some(prep.load_path.as_path());
                if engine
                    .add_external_subtitle(&prep.load_path, &prep.original_path, Some(&disc.title), disc.language.as_deref(), select)
                    .is_err()
                {
                    failed.push((disc, prep));
                } else if explicit_key.as_deref() == Some(normalize_path_key(&prep.original_path).as_str()) {
                    self.explicit_sub_for_open = None;
                }
            }
        }
        self.pending_subs = failed;
    }

    fn select_sub_in(&mut self, slot: SubSlot, id: Option<i64>) {
        if let Some(ref mut eng) = self.engine {
            eng.select_subtitle_in(slot, id);
        }
        // Mirror selection immediately so back-to-back commands see consistent state.
        for t in &mut self.state.subtitle_tracks {
            match slot {
                SubSlot::Bottom => {
                    t.selected = id == Some(t.id);
                    if t.selected {
                        t.selected_top = false;
                    }
                }
                SubSlot::Top => {
                    t.selected_top = id == Some(t.id);
                    if t.selected_top {
                        t.selected = false;
                    }
                }
            }
        }
        self.notify_state_changed();
    }

    fn add_audio_file(&mut self, path: PathBuf) -> Result<(), String> {
        let key = normalize_path_key(&path);
        let have = self.state.audio_tracks.iter().find(|t| t.external_path.as_deref().is_some_and(|p| normalize_path_key(Path::new(p)) == key)).map(|t| t.id);
        let Some(engine) = self.engine.as_mut() else { return Err("No engine.".into()) };
        let res = match have {
            Some(id) => {
                engine.select_audio(id);
                Ok(())
            }
            None => {
                let video_stem = self.current_file.as_deref().and_then(|p| p.file_stem()).and_then(|s| s.to_str()).unwrap_or("");
                let lang = detect_language_from_filename(path.file_stem().and_then(|s| s.to_str()).unwrap_or(""), video_stem);
                let title = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                engine.add_external_audio(&path, &title, lang.as_deref(), true)
            }
        };
        if res.is_err() {
            self.state.error = Some("Could not play this sound file.".to_string());
        }
        self.poll_engine();
        self.notify_state_changed();
        res
    }

    fn add_sub_file_in(&mut self, slot: SubSlot, path: PathBuf) -> Result<(), String> {
        let want_key = normalize_path_key(&path);
        if let Some(existing_id) = self.state.subtitle_tracks.iter().find_map(|t| {
            t.external_path
                .as_deref()
                .filter(|p| normalize_path_key(Path::new(p)) == want_key)
                .map(|_| t.id)
        }) {
            self.select_sub_in(slot, Some(existing_id));
            return Ok(());
        }

        let cache_dir = subtitle_cache_dir(&self.data_root);
        let prep = match prepare_utf8_subtitle_file(&path, &cache_dir) {
            Ok(p) => p,
            Err(_) => {
                let msg = "Could not load subtitle file.".to_string();
                self.state.error = Some(msg.clone());
                self.notify_state_changed();
                return Err(msg);
            }
        };
        let title = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_string);
        let video_stem = self
            .current_file
            .as_deref()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .unwrap_or("");
        let sub_stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let lang = detect_language_from_filename(sub_stem, video_stem);

        if let Some(ref mut engine) = self.engine {
            if let Err(msg) = engine.add_external_subtitle_in(
                slot,
                &prep.load_path,
                &prep.original_path,
                title.as_deref(),
                lang.as_deref(),
                true,
            ) {
                self.state.error = Some(msg.clone());
                self.notify_state_changed();
                return Err(msg);
            }
        }
        self.poll_engine();
        self.notify_state_changed();
        Ok(())
    }

    fn reload_synced_sub(&mut self, slot: SubSlot, sub_path: &Path) {
        let target_key = normalize_path_key(sub_path);
        let matching_ids: Vec<i64> = self
            .state
            .subtitle_tracks
            .iter()
            .filter(|t| {
                t.external_path
                    .as_deref()
                    .map(|p| normalize_path_key(Path::new(p)) == target_key)
                    .unwrap_or(false)
            })
            .map(|t| t.id)
            .collect();

        if let Some(ref mut eng) = self.engine {
            eng.invalidate_external_cache(sub_path);
            for id in matching_ids {
                let _ = eng.remove_subtitle(id);
            }
        }
        self.state.subtitle_tracks.retain(|t| {
            t.external_path
                .as_deref()
                .map(|p| normalize_path_key(Path::new(p)) != target_key)
                .unwrap_or(true)
        });

        let cache_dir = subtitle_cache_dir(&self.data_root);
        if let Ok(prep) = prepare_utf8_subtitle_file(sub_path, &cache_dir) {
            let title = sub_path
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string);
            let video_stem = self
                .current_file
                .as_deref()
                .and_then(|p| p.file_stem())
                .and_then(|s| s.to_str())
                .unwrap_or("");
            let sub_stem = sub_path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            let lang = detect_language_from_filename(sub_stem, video_stem);
            if let Some(ref mut eng) = self.engine {
                let _ = eng.add_external_subtitle_in(
                    slot,
                    &prep.load_path,
                    &prep.original_path,
                    title.as_deref(),
                    lang.as_deref(),
                    true,
                );
            }
        }
        self.set_sub_delay_in(slot, 0.0);
        self.poll_engine();
    }

    fn set_sub_delay_in(&mut self, slot: SubSlot, seconds: f64) {
        let clamped = if seconds.is_finite() {
            (seconds.clamp(-600.0, 600.0) * 1000.0).round() / 1000.0
        } else {
            0.0
        };
        match slot {
            SubSlot::Bottom => self.state.sub_delay = clamped,
            SubSlot::Top => self.state.sub_delay_top = clamped,
        }
        if let Some(ref mut eng) = self.engine {
            eng.set_sub_delay_in(slot, clamped);
        }
        if self.state.music && slot == SubSlot::Bottom {
            self.update_lrc_line();
        }
        self.notify_state_changed();
    }

    fn adjust_sub_delay_in(&mut self, slot: SubSlot, delta: f64) {
        let cur = match slot {
            SubSlot::Bottom => self.state.sub_delay,
            SubSlot::Top => self.state.sub_delay_top,
        };
        let next = if delta.is_finite() {
            ((cur + delta).clamp(-600.0, 600.0) * 1000.0).round() / 1000.0
        } else {
            cur
        };
        self.set_sub_delay_in(slot, next);
    }

    fn swap_subs(&mut self) {
        let bottom_id = self.state.selected_subtitle_in(SubSlot::Bottom).map(|t| t.id);
        let top_id = self.state.selected_subtitle_in(SubSlot::Top).map(|t| t.id);
        let bottom_delay = self.state.sub_delay;
        let top_delay = self.state.sub_delay_top;

        if let Some(ref mut eng) = self.engine {
            eng.swap_subtitles(bottom_id, top_id, bottom_delay, top_delay);
        }
        self.state.sub_delay = top_delay;
        self.state.sub_delay_top = bottom_delay;
        for t in &mut self.state.subtitle_tracks {
            std::mem::swap(&mut t.selected, &mut t.selected_top);
        }
        self.notify_state_changed();
    }

    fn reset_online_for_open(&mut self) {
        self.downloaded.clear();
        self.subs.cancel_all();
        self.subs.clear_active_hits();
        self.online = OnlineSubs {
            for_serial: self.open_serial,
            ..OnlineSubs::default()
        };
    }

    fn start_online_search(&mut self, quiet: bool) {
        if self.state.music {
            return;
        }
        let Some(video_path) = self.current_file.clone() else {
            return;
        };
        let langs = normalize_langs(&self.settings_store.get().preferred_sub_langs);
        if !quiet {
            self.manual_search_started_for_open = true;
        }

        if let Some(cached) = self.subs.cached_search(&video_path, &langs).cloned() {
            let first_lang = langs[0].clone();
            self.online.for_serial = self.open_serial;
            self.online.hits = cached.hits.iter().map(|h| h.view.clone()).collect();
            self.online.notes = if quiet { Vec::new() } else { cached.notes };
            self.online.pending.clear();
            self.online.search = SearchState::Done;
            self.online.downloading = None;
            if quiet {
                self.online.suggestion = pick_suggestion_index(&cached.hits, &first_lang);
            }
            self.subs.set_active_hits(cached.hits);
            self.notify_state_changed();
            return;
        }

        if !quiet {
            self.online.for_serial = self.open_serial;
            self.online.search = SearchState::Searching;
            self.online.pending = langs.clone();
            self.online.hits.clear();
            self.online.notes.clear();
            self.online.loaded.clear();
            self.online.downloading = None;
            self.subs.clear_active_hits();
            self.notify_state_changed();
        }

        if let Err(msg) = self
            .subs
            .start_search(self.open_serial, &video_path, &langs, quiet)
        {
            if !quiet {
                self.online.search = SearchState::Failed(msg);
                self.notify_state_changed();
            }
        }
    }

    fn start_online_download(&mut self, index: usize, slot: SubSlot) {
        let Some(video_path) = self.current_file.clone() else {
            return;
        };
        if self.online.for_serial != self.open_serial {
            return;
        }
        // Here already: show it again, do not write a second file.
        let have = self.online.hits.get(index).and_then(|h| self.downloaded.get(&h.key)).filter(|p| p.is_file()).cloned();
        if let Some(path) = have {
            let _ = self.add_sub_file_in(slot, path);
            return;
        }
        self.online.downloading = Some(index);
        self.notify_state_changed();
        if let Err(msg) = self
            .subs
            .start_download(self.open_serial, index, slot, &video_path)
        {
            self.online.downloading = None;
            self.state.error = Some(msg);
            self.notify_state_changed();
        }
    }

    fn start_auto_sync(&mut self, slot: SubSlot, explicit_path: Option<PathBuf>) {
        let Some(video_path) = self.current_file.clone() else {
            return;
        };
        self.online.sync_slot = slot;

        let sub_path = match explicit_path {
            Some(p) => p,
            None => match self.state.selected_subtitle_in(slot) {
                Some(t) if !t.external => {
                    self.online.sync = SyncState::Failed(
                        "This subtitle is inside the video and is already in time.".to_string(),
                    );
                    self.notify_state_changed();
                    return;
                }
                Some(t) => match t.external_path.as_deref() {
                    Some(p) if !p.is_empty() => PathBuf::from(p),
                    _ => {
                        self.online.sync = SyncState::Failed(
                            "This subtitle is inside the video and is already in time.".to_string(),
                        );
                        self.notify_state_changed();
                        return;
                    }
                },
                None => {
                    self.online.sync =
                        SyncState::Failed("Select an external subtitle first.".to_string());
                    self.notify_state_changed();
                    return;
                }
            },
        };

        // Sound from its own file is read from that file.
        let audio = self.state.selected_audio();
        let (video_path, audio_id) = match audio.and_then(|a| a.external_path.clone()) {
            Some(p) => (PathBuf::from(p), None),
            None => (video_path, audio.map(|a| a.id)),
        };
        let duration = self.state.duration;
        self.online.sync = SyncState::Running {
            fraction: 0.0,
            matching: false,
        };
        self.notify_state_changed();

        self.subs.start_sync(
            self.open_serial,
            slot,
            &video_path,
            &sub_path,
            audio_id,
            duration,
        );
    }

    fn undo_auto_sync(&mut self, slot: SubSlot) {
        self.online.sync_slot = slot;
        let Some(sub_path) = self
            .state
            .selected_subtitle_in(slot)
            .and_then(|t| t.external.then_some(t.external_path.as_deref()).flatten())
            .map(PathBuf::from)
        else {
            self.online.sync =
                SyncState::Failed("No external subtitle is selected.".to_string());
            self.notify_state_changed();
            return;
        };

        match self.subs.undo_sync(&sub_path) {
            Ok(()) => {
                self.reload_synced_sub(slot, &sub_path);
                self.online.sync = SyncState::Idle;
            }
            Err(msg) => {
                self.online.sync = SyncState::Failed(msg);
            }
        }
        self.notify_state_changed();
    }

    fn toggle_sub_lang(&mut self, raw_lang: String) {
        let norm = normalize_iso_lang(&raw_lang);
        if norm.is_empty() {
            return;
        }
        let langs = &mut self.settings_store.get_mut().preferred_sub_langs;
        if let Some(pos) = langs.iter().position(|l| l.eq_ignore_ascii_case(&norm)) {
            if langs.len() <= 1 {
                return;
            }
            langs.remove(pos);
        } else {
            langs.push(norm);
        }
        self.save_settings_now();
        let saved = self.settings_store.get().clone();
        if let Some(ref mut eng) = self.engine {
            eng.apply_settings(&saved);
        }
        self.sync_sub_margin();
        self.online.loaded.clear();
        self.online.suggestion = None;
        if self.current_file.is_some() {
            self.start_online_search(false);
        } else {
            self.notify_state_changed();
        }
    }

    fn maybe_start_quiet_suggestion(&mut self) {
        if self.state.music
            || self.suggestion_checked_for_open
            || self.manual_search_started_for_open
            || !self.file_loaded_for_open
            || !self.scan_done_for_open
            || self.state.duration <= 0.0
        {
            return;
        }
        self.suggestion_checked_for_open = true;

        if !self.settings_store.get().suggest_online_subs {
            return;
        }
        let Some(ref video_path) = self.current_file else {
            return;
        };

        let video_stem = video_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        let mut existing_langs: Vec<Option<String>> = self
            .state
            .subtitle_tracks
            .iter()
            .map(|t| {
                t.lang.clone().or_else(|| {
                    t.external_path
                        .as_deref()
                        .and_then(|p| Path::new(p).file_stem().and_then(|s| s.to_str()))
                        .and_then(|stem| detect_language_from_filename(stem, video_stem))
                })
            })
            .collect();
        existing_langs.extend(self.discovered_sub_langs.iter().cloned());

        if should_suggest_for_video(
            video_path,
            self.state.duration,
            &self.settings_store.get().preferred_sub_langs,
            &existing_langs,
        )
        .is_some()
        {
            self.start_online_search(true);
        }
    }

    fn handle_subs_events(&mut self) {
        let events = self.subs.drain_events();
        if events.is_empty() {
            return;
        }
        let mut changed = false;
        for ev in events {
            match ev {
                SubsEvent::SearchDone {
                    serial,
                    quiet,
                    cache_key,
                    first_lang,
                    hits,
                    notes,
                    pending,
                    done,
                } => {
                    if done && notes.is_empty() {
                        self.subs.put_cache(cache_key, CachedSearch { hits: hits.clone(), notes: notes.clone() });
                    }
                    if serial != self.open_serial || self.current_file.is_none() {
                        continue;
                    }
                    if quiet && self.manual_search_started_for_open {
                        continue;
                    }
                    // Better results push others down: marks follow their result.
                    let place = |i: &usize| self.online.hits.get(*i).and_then(|o| hits.iter().position(|h| h.view.key == o.key));
                    let downloading = self.online.downloading.as_ref().and_then(place);
                    let loaded = self.online.loaded.iter().filter_map(place).collect();
                    self.online.downloading = downloading;
                    self.online.loaded = loaded;
                    self.online.for_serial = serial;
                    self.online.hits = hits.iter().map(|h| h.view.clone()).collect();
                    self.online.notes = if quiet { Vec::new() } else { notes };
                    self.online.pending = pending;
                    self.online.search = if done { SearchState::Done } else { SearchState::Searching };
                    if quiet {
                        self.online.suggestion = pick_suggestion_index(&hits, &first_lang);
                    }
                    self.subs.set_active_hits(hits);
                    changed = true;
                }
                SubsEvent::SearchFailed {
                    serial,
                    quiet,
                    error,
                } => {
                    if serial != self.open_serial || quiet {
                        continue;
                    }
                    self.online.for_serial = serial;
                    self.online.pending.clear();
                    self.online.search = SearchState::Failed(error);
                    changed = true;
                }
                SubsEvent::DownloadDone {
                    serial,
                    key,
                    slot,
                    saved_path,
                    needs_sync,
                } => {
                    if serial != self.open_serial {
                        continue;
                    }
                    self.online.downloading = None;
                    if let Some(index) = self.online.hits.iter().position(|h| h.key == key).filter(|i| !self.online.loaded.contains(i)) {
                        self.online.loaded.push(index);
                    }
                    self.downloaded.insert(key, saved_path.clone());
                    let _ = self.add_sub_file_in(slot, saved_path.clone());
                    if needs_sync {
                        self.start_auto_sync(slot, Some(saved_path));
                    }
                    changed = true;
                }
                SubsEvent::DownloadFailed { serial, error } => {
                    if serial != self.open_serial {
                        continue;
                    }
                    self.online.downloading = None;
                    self.state.error = Some(error);
                    changed = true;
                }
                SubsEvent::SyncProgress {
                    serial,
                    slot,
                    fraction,
                    matching,
                } => {
                    if serial != self.open_serial {
                        continue;
                    }
                    self.online.sync_slot = slot;
                    self.online.sync = SyncState::Running { fraction, matching };
                    changed = true;
                }
                SubsEvent::SyncDone {
                    serial,
                    slot,
                    sub_path,
                    summary,
                } => {
                    if serial != self.open_serial {
                        continue;
                    }
                    self.reload_synced_sub(slot, &sub_path);
                    self.online.sync_slot = slot;
                    self.online.sync = SyncState::Done {
                        summary,
                        can_undo: self.subs.has_backup(&sub_path),
                    };
                    changed = true;
                }
                SubsEvent::SyncFailed {
                    serial,
                    slot,
                    error,
                } => {
                    if serial != self.open_serial {
                        continue;
                    }
                    self.online.sync_slot = slot;
                    self.online.sync = SyncState::Failed(error);
                    changed = true;
                }
            }
        }
        if changed {
            self.notify_state_changed();
        }
    }

    fn handle_update_events(&mut self) {
        let events = self.update.drain_events();
        if events.is_empty() {
            return;
        }
        let mut changed = false;
        let mut launch_now: Option<PathBuf> = None;

        for ev in events {
            match ev {
                // With both windows open the film window has the update.
                UpdateEvent::Offer(_) if self.music_window && !self.alone() => {}
                UpdateEvent::Offer(offer) => {
                    if matches!(
                        self.update_view.phase,
                        UpdatePhase::Downloading(_) | UpdatePhase::Ready | UpdatePhase::Installing
                    ) {
                        continue;
                    }
                    self.update.set_active_offer(Some(offer.clone()));
                    self.update_view = UpdateView {
                        phase: UpdatePhase::Available,
                        version: offer.version,
                        notes: offer.notes,
                        size: offer.pkg.size,
                        other_open: false,
                    };
                    changed = true;
                }
                UpdateEvent::UpToDate => {
                    if matches!(
                        self.update_view.phase,
                        UpdatePhase::Downloading(_) | UpdatePhase::Ready | UpdatePhase::Installing
                    ) {
                        continue;
                    }
                    self.update.set_active_offer(None);
                    self.update.set_ready_installer(None);
                    self.update_view = UpdateView {
                        phase: UpdatePhase::UpToDate,
                        ..UpdateView::default()
                    };
                    changed = true;
                }
                UpdateEvent::CheckFailed(msg) => {
                    if matches!(
                        self.update_view.phase,
                        UpdatePhase::Downloading(_) | UpdatePhase::Ready | UpdatePhase::Installing
                    ) {
                        continue;
                    }
                    self.update.set_active_offer(None);
                    self.update.set_ready_installer(None);
                    self.update_view = UpdateView {
                        phase: UpdatePhase::Failed(msg),
                        ..UpdateView::default()
                    };
                    changed = true;
                }
                UpdateEvent::Progress(frac) => {
                    if matches!(self.update_view.phase, UpdatePhase::Downloading(_)) {
                        self.update_view.phase = UpdatePhase::Downloading(frac);
                        changed = true;
                    }
                }
                UpdateEvent::Downloaded(path) => {
                    if self.state.is_playing() || !self.alone() {
                        self.update.set_ready_installer(Some(path));
                        self.update_view.phase = UpdatePhase::Ready;
                        self.update_view.other_open = !self.alone();
                        changed = true;
                    } else {
                        launch_now = Some(path);
                    }
                }
                UpdateEvent::DownloadFailed(msg) => {
                    // Keep `version` set so UI knows this was a download failure and offers "Try again".
                    self.update.set_ready_installer(None);
                    self.update_view.phase = UpdatePhase::Failed(msg);
                    changed = true;
                }
            }
        }

        if let Some(installer) = launch_now {
            self.launch_update_installer(installer);
        } else if changed {
            self.notify_state_changed();
        }
    }

    fn current_normal_rect(&self) -> RECT {
        if let Some(saved) = self.saved_fullscreen {
            return saved.rect;
        }
        if unsafe { IsZoomed(self.hwnd).as_bool() || IsIconic(self.hwnd).as_bool() } {
            return self.last_normal_rect;
        }
        let mut cur = RECT::default();
        if unsafe { GetWindowRect(self.hwnd, &mut cur) }.is_ok() {
            cur
        } else {
            self.last_normal_rect
        }
    }

    fn launch_update_installer(&mut self, installer: PathBuf) {
        if self.update_installing {
            return;
        }
        self.update_installing = true;
        self.update_view.phase = UpdatePhase::Installing;
        self.notify_state_changed();

        self.flush_settings();
        self.flush_volumes();
        self.save_current_resume(true);
        self.save_window_bounds();

        let nr = self.current_normal_rect();
        let after = AfterUpdateState {
            path: self
                .current_file
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
            position: self.state.position,
            paused: self.state.paused,
            fullscreen: self.state.fullscreen,
            rect: Some([nr.left, nr.top, nr.right, nr.bottom]),
        };
        let _ = crate::update::write_after_update(&self.data_root, &after);

        match crate::update::spawn_installer(&installer, self.hidden, true) {
            Ok(()) => {
                self.quit_requested = true;
                unsafe {
                    let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
            Err(msg) => {
                self.update_installing = false;
                self.update_view.phase = UpdatePhase::Failed(msg);
                self.notify_state_changed();
            }
        }
    }

    fn maybe_install_ready_update(&mut self) -> bool {
        if self.update_installing || !self.alone() {
            return false;
        }
        let Some(installer) = self.update.take_ready_installer() else {
            return false;
        };
        self.launch_update_installer(installer);
        true
    }

    fn maybe_launch_ready_update_on_close(&mut self) {
        if self.update_installing || !self.alone() {
            return;
        }
        let Some(installer) = self.update.take_ready_installer() else {
            return;
        };
        self.update_installing = true;
        // The window was closed: update quietly, the new version waits for the next start.
        let _ = crate::update::spawn_installer(&installer, self.hidden, false);
    }

    fn serialize_update_state(&self) -> String {
        let (phase_name, progress, error) = match &self.update_view.phase {
            UpdatePhase::Idle => ("idle", None, None),
            UpdatePhase::Off => ("off", None, None),
            UpdatePhase::Checking => ("checking", None, None),
            UpdatePhase::UpToDate => ("up_to_date", None, None),
            UpdatePhase::Available => ("available", None, None),
            UpdatePhase::Downloading(f) => ("downloading", Some(*f), None),
            UpdatePhase::Ready => ("ready", None, None),
            UpdatePhase::Installing => ("installing", None, None),
            UpdatePhase::Failed(m) => ("failed", None, Some(m.as_str())),
        };
        let is_small = self.update.active_offer().map(|o| o.pkg.is_small);
        let offer_build = self.update.active_offer().map(|o| o.build);
        serde_json::json!({
            "enabled": self.update.is_enabled(),
            "current_version": crate::update::current_version(),
            "current_build": crate::update::compiled_build(),
            "phase": phase_name,
            "progress": progress,
            "error": error,
            "version": self.update_view.version,
            "build": offer_build,
            "size": self.update_view.size,
            "is_small": is_small,
            "notes": self.update_view.notes,
        })
        .to_string()
    }

    fn serialize_sync_state(&self) -> String {
        let slot = match self.online.sync_slot {
            SubSlot::Bottom => "bottom",
            SubSlot::Top => "top",
        };
        let (sync_name, fraction, matching, summary, can_undo, sync_err) = match &self.online.sync {
            SyncState::Idle => ("idle", None, None, None, None, None),
            SyncState::Running { fraction, matching } => {
                ("running", Some(*fraction), Some(*matching), None, None, None)
            }
            SyncState::Done { summary, can_undo } => (
                "done",
                None,
                None,
                Some(summary.as_str()),
                Some(*can_undo),
                None,
            ),
            SyncState::Failed(e) => ("failed", None, None, None, None, Some(e.as_str())),
        };
        let (search_name, search_err) = match &self.online.search {
            SearchState::Idle => ("idle", None),
            SearchState::Searching => ("searching", None),
            SearchState::Done => ("done", None),
            SearchState::Failed(e) => ("failed", Some(e.as_str())),
        };
        let hits: Vec<_> = self
            .online
            .hits
            .iter()
            .enumerate()
            .map(|(i, h)| {
                serde_json::json!({
                    "index": i,
                    "release": h.release,
                    "lang": h.lang,
                    "match_kind": h.match_kind,
                    "provider": h.provider,
                    "hearing_impaired": h.hearing_impaired,
                    "downloads": h.downloads,
                })
            })
            .collect();
        serde_json::json!({
            "slot": slot,
            "sync": sync_name,
            "fraction": fraction,
            "matching": matching,
            "summary": summary,
            "can_undo": can_undo,
            "error": sync_err,
            "search": search_name,
            "search_error": search_err,
            "hits": hits,
            "downloading": self.online.downloading,
            "loaded": self.online.loaded,
            "suggestion": self.online.suggestion,
            "notes": self.online.notes,
            "pending": self.online.pending,
        })
        .to_string()
    }

    fn poll_engine(&mut self) {
        let events = match self.engine.as_mut() {
            Some(eng) => eng.poll_events(),
            None => return,
        };
        if events.is_empty() {
            return;
        }

        let mut changed = false;
        let mut trigger_auto_next = false;
        let mut trigger_music_error_skip = false;
        let mut trigger_ready_update = false;
        let mut fit_video_size: Option<(u32, u32)> = None;

        let mut retry_subs = false;
        let mut pos_changed = false;
        for ev in events {
            match ev {
                EngineEvent::StartFile => {
                    retry_subs = true;
                    self.state.loading = true;
                    self.state.eof_reached = false;
                    self.state.error = None;
                    changed = true;
                }
                EngineEvent::FileLoaded => {
                    self.file_loaded_for_open = true;
                    if self.state.music {
                        self.state.loading = false;
                        self.music_error_before_scan = false;
                        self.music_last_dir_prev = false;
                        self.play_order.mark_loaded();
                        self.update_lrc_line();
                    }
                    retry_subs = true;
                    changed = true;
                }
                EngineEvent::FirstFrame => {
                    // The cover fades only when there is a picture under it.
                    if self.state.loading && self.file_loaded_for_open {
                        self.state.loading = false;
                        changed = true;
                    }
                }
                // The old file makes room for the next one, which is already loading.
                EngineEvent::EndFile { replaced: true, .. } => {}
                EngineEvent::EndFile { eof, error, .. } => {
                    self.state.loading = false;
                    if let Some(msg) = error {
                        self.state.error = Some(msg);
                        if self.state.music {
                            trigger_music_error_skip = true;
                        }
                    }
                    if eof {
                        self.state.eof_reached = true;
                        if let Some(ref p) = self.current_file {
                            self.resume_store.clear(p, self.current_file_size);
                            self.save_resume_now();
                            self.rebuild_recents();
                        }
                        if self.state.music {
                            trigger_auto_next = true;
                        } else if self.update.ready_installer().is_some() {
                            trigger_ready_update = true;
                        } else if self.settings_store.get().auto_next
                            && self.playlist.has_next()
                            && !self.is_visible()
                        {
                            trigger_auto_next = true;
                        }
                    }
                    changed = true;
                }
                // Late positions of the old file do not count for the new one.
                EngineEvent::Position(_) if !self.file_loaded_for_open => {}
                EngineEvent::Position(pos) => {
                    if (self.state.position - pos).abs() > 0.01 {
                        self.state.position = pos.max(0.0);
                        pos_changed = true;
                        if self.update_lrc_line() {
                            changed = true;
                        }
                        self.sync_smtc(false);
                    }
                    if self.state.is_playing() {
                        let now = self.clock.now_secs();
                        if self.periodic_saver.should_save(now) {
                            self.periodic_saver.mark_saved(now);
                            self.save_current_resume(true);
                        }
                    }
                }
                EngineEvent::Duration(dur) => {
                    self.state.duration = dur.max(0.0);
                    if self.state.music && dur > 0.0 && self.music.track.duration.is_none() {
                        self.music.track.duration = Some(dur);
                    }
                    changed = true;
                }
                EngineEvent::Paused(paused) => {
                    if self.state.paused != paused {
                        self.state.paused = paused;
                        if paused {
                            self.save_current_resume(true);
                            if self.update.ready_installer().is_some() {
                                trigger_ready_update = true;
                            }
                        }
                        changed = true;
                    }
                }
                EngineEvent::Buffering(buf) => {
                    if self.state.buffering != buf {
                        self.state.buffering = buf;
                        changed = true;
                    }
                }
                EngineEvent::Volume(vol) => {
                    if (self.state.volume - vol).abs() > 0.01 {
                        self.state.volume = vol;
                        changed = true;
                    }
                }
                EngineEvent::Muted(muted) => {
                    if self.state.muted != muted {
                        self.state.muted = muted;
                        changed = true;
                    }
                }
                EngineEvent::Speed(speed) => {
                    if (self.state.speed - speed).abs() > 0.001 {
                        self.state.speed = speed;
                        changed = true;
                    }
                }
                EngineEvent::SubDelay(delay) => {
                    if (self.state.sub_delay - delay).abs() > 0.0005 {
                        self.state.sub_delay = delay;
                        changed = true;
                    }
                }
                EngineEvent::SubDelayTop(delay) => {
                    if (self.state.sub_delay_top - delay).abs() > 0.0005 {
                        self.state.sub_delay_top = delay;
                        changed = true;
                    }
                }
                EngineEvent::EofReached(eof) => {
                    if self.state.eof_reached != eof {
                        self.state.eof_reached = eof;
                        if eof {
                            if let Some(ref p) = self.current_file {
                                self.resume_store.clear(p, self.current_file_size);
                                self.save_resume_now();
                                self.rebuild_recents();
                            }
                            if self.state.music {
                                trigger_auto_next = true;
                            } else if self.update.ready_installer().is_some() {
                                trigger_ready_update = true;
                            } else if self.settings_store.get().auto_next
                                && self.playlist.has_next()
                                && !self.is_visible()
                            {
                                trigger_auto_next = true;
                            }
                        }
                        changed = true;
                    }
                }
                EngineEvent::Tracks { audio, subtitles } => {
                    self.state.audio_tracks = audio;
                    self.state.subtitle_tracks = subtitles;
                    changed = true;
                }
                EngineEvent::SubText { slot, text } => {
                    if self.state.music && slot == SubSlot::Bottom && self.lrc.is_some() {
                        continue;
                    }
                    let cur = &mut self.sub_text[slot as usize];
                    if *cur != text {
                        *cur = text;
                        changed = true;
                    }
                }
                EngineEvent::VideoSize(sz) => {
                    if self.state.music {
                        if self.state.video_size.is_some() {
                            self.state.video_size = None;
                            changed = true;
                        }
                    } else {
                        self.state.video_size = sz;
                        if self.pending_fit_to_video {
                            if let Some(v) = sz {
                                if v.width > 0 && v.height > 0 {
                                    self.pending_fit_to_video = false;
                                    fit_video_size = Some((v.width, v.height));
                                }
                            }
                        }
                        changed = true;
                    }
                }
                EngineEvent::MediaTitle(title) => {
                    if !title.trim().is_empty() && self.current_file.is_some() {
                        // Prefer clean file stem unless file has no stem.
                        if self.state.title.is_empty() {
                            self.state.title = title;
                            self.update_window_title();
                            changed = true;
                        }
                    }
                }
                EngineEvent::Shutdown => {}
            }
        }

        if retry_subs {
            self.flush_pending_subs();
        }
        self.maybe_start_quiet_suggestion();

        if let Some((vw, vh)) = fit_video_size {
            self.fit_window_to_video(vw, vh);
        }

        if changed {
            self.update_sleep_inhibition();
            self.notify_state_changed();
        } else if pos_changed && (self.state.sub_margin_px != 0 || self.last_paint.animating) {
            // A position tick repaints only while the bar shows (the UI sets a sub margin exactly then);
            // with the controls hidden a new time-pos costs no UI frame.
            self.notify_state_changed();
        }

        if trigger_music_error_skip && self.try_skip_broken_music() {
            return;
        }

        if trigger_ready_update && self.maybe_install_ready_update() {
            return;
        }

        if trigger_auto_next {
            if self.state.music {
                self.advance_music_eof();
            } else if let Some(next_path) = self.playlist.next_path().map(Path::to_path_buf) {
                self.open_file_internal(next_path, None, false, false, OpenNav::Stepped);
            }
        }
    }

    fn fit_window_to_video(&mut self, video_w: u32, video_h: u32) {
        if self.state.music || self.hidden || self.state.fullscreen || video_w == 0 || video_h == 0 {
            return;
        }
        if unsafe { IsZoomed(self.hwnd).as_bool() || IsIconic(self.hwnd).as_bool() } {
            return;
        }
        if is_window_snapped(self.hwnd) {
            return;
        }

        let mut win_rc = RECT::default();
        if unsafe { GetWindowRect(self.hwnd, &mut win_rc) }.is_err() {
            return;
        }
        let width = (win_rc.right - win_rc.left).max(1);
        let dpi = self.dpi();
        let min_h = (MIN_HEIGHT_DIP * dpi / 96.0).round() as i32;

        let work = monitor_work_rect_for_hwnd(self.hwnd);
        let max_h = (work.bottom - work.top).max(min_h);

        let desired_h = ((width as f64) * (video_h as f64) / (video_w as f64)).round() as i32;
        let clamped_h = desired_h.clamp(min_h, max_h);

        let mut x = win_rc.left;
        let mut y = win_rc.top;
        if x + width > work.right {
            x = (work.right - width).max(work.left);
        }
        if x < work.left {
            x = work.left;
        }
        if y + clamped_h > work.bottom {
            y = (work.bottom - clamped_h).max(work.top);
        }
        if y < work.top {
            y = work.top;
        }

        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                None,
                x,
                y,
                width,
                clamped_h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        self.sync_client_size();
    }

    /// Full screen follows the maximized state of the window, whatever caused it (button, F, title bar, Win+Up, snap).
    fn follow_window_state(&mut self) {
        if self.hidden || unsafe { IsIconic(self.hwnd).as_bool() } {
            return;
        }
        let full = unsafe { IsZoomed(self.hwnd).as_bool() };
        if full {
            unsafe { SetTimer(Some(self.hwnd), TIMER_SETTLE, 260, None) };
        }
        if full == self.state.fullscreen {
            return;
        }
        self.state.fullscreen = full;
        unsafe {
            let style = GetWindowLongW(self.hwnd, GWL_STYLE);
            let boxed = style & WS_MAXIMIZEBOX.0 as i32 != 0;
            if full && boxed {
                // Maximized by Windows itself (title bar, Win+Up, snap): grow over the taskbar.
                SetWindowLongW(self.hwnd, GWL_STYLE, style & !(WS_MAXIMIZEBOX.0 as i32));
                let m = monitor_full_rect_for_hwnd(self.hwnd);
                let _ = SetWindowPos(self.hwnd, None, m.left, m.top, m.right - m.left, m.bottom - m.top, SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE);
            } else if !full && !boxed {
                SetWindowLongW(self.hwnd, GWL_STYLE, style | (WS_MAXIMIZEBOX.0 | WS_CAPTION.0 | WS_THICKFRAME.0) as i32);
                let _ = SetWindowPos(self.hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
        mark_fullscreen_window(self.hwnd, full);
        set_dwm_rounded_corners(self.hwnd, !full);
        if !full {
            self.apply_always_on_top(self.settings_store.get().always_on_top);
        }
        self.notify_state_changed();
    }

    /// Maximized WITH a caption reads as an ordinary maximized window: clocks, taskbars and overlays of other programs
    /// then stay above the film. Without it, it is full screen for them too. Windows needs the caption only to animate.
    fn settle_fullscreen(&self) {
        unsafe {
            if self.state.fullscreen && !IsIconic(self.hwnd).as_bool() && IsZoomed(self.hwnd).as_bool() {
                let style = GetWindowLongW(self.hwnd, GWL_STYLE);
                SetWindowLongW(self.hwnd, GWL_STYLE, style & !((WS_CAPTION.0 | WS_THICKFRAME.0) as i32));
                let _ = SetWindowPos(self.hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
    }

    fn set_fullscreen(&mut self, enable: bool) {
        if self.state.fullscreen == enable {
            return;
        }
        if !self.hidden {
            if enable && unsafe { IsZoomed(self.hwnd).as_bool() } {
                self.follow_window_state();
                self.sync_client_size();
                return;
            }
            unsafe {
                // The frame styles are what DWM animates; check_taskbar may have dropped them.
                // With a maximize box Windows keeps a maximized window off the taskbar, so full screen drops that bit.
                let style = GetWindowLongW(self.hwnd, GWL_STYLE);
                let full = (style & !(WS_MAXIMIZEBOX.0 as i32)) | (WS_CAPTION.0 | WS_THICKFRAME.0) as i32;
                SetWindowLongW(self.hwnd, GWL_STYLE, full);
                let _ = ShowWindow(self.hwnd, if enable { SW_MAXIMIZE } else { SW_RESTORE });
            }
            self.follow_window_state();
            // WM_SIZE sent inside ShowWindow could not borrow the App: apply the real size now.
            self.sync_client_size();
            return;
        }
        if enable {
            let style = unsafe { GetWindowLongW(self.hwnd, GWL_STYLE) };
            let ex_style = unsafe { GetWindowLongW(self.hwnd, GWL_EXSTYLE) };
            let maximized_or_iconic =
                unsafe { IsZoomed(self.hwnd).as_bool() || IsIconic(self.hwnd).as_bool() };
            let mut rect = RECT::default();
            if maximized_or_iconic {
                rect = self.last_normal_rect;
            } else if unsafe { GetWindowRect(self.hwnd, &mut rect) }.is_ok() {
                self.last_normal_rect = rect;
            } else {
                rect = self.last_normal_rect;
            }
            // Leaving full screen always returns to a normal window at last_normal_rect, never maximized.
            let normal_style = (style & !((WS_MAXIMIZE.0 | WS_POPUP.0) as i32))
                | (WS_OVERLAPPEDWINDOW.0 | WS_CLIPCHILDREN.0) as i32;
            self.saved_fullscreen = Some(SavedWindowState {
                style: normal_style,
                ex_style,
                rect,
            });

            let mon_rc = monitor_full_rect_for_hwnd(self.hwnd);
            let mut fs_style = (style & !((WS_OVERLAPPEDWINDOW.0 | WS_MAXIMIZE.0) as i32))
                | (WS_POPUP.0 | WS_CLIPCHILDREN.0 | WS_MINIMIZEBOX.0) as i32;
            if self.hidden {
                fs_style &= !(WS_VISIBLE.0 as i32);
            } else {
                fs_style |= WS_VISIBLE.0 as i32;
            }

            self.state.fullscreen = true;
            set_dwm_rounded_corners(self.hwnd, false);
            let swp = SWP_FRAMECHANGED
                | SWP_NOOWNERZORDER
                | if self.hidden {
                    SWP_NOACTIVATE
                } else {
                    SET_WINDOW_POS_FLAGS(0)
                };
            unsafe {
                SetWindowLongW(self.hwnd, GWL_STYLE, fs_style);
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOP),
                    mon_rc.left,
                    mon_rc.top,
                    mon_rc.right - mon_rc.left,
                    mon_rc.bottom - mon_rc.top,
                    swp,
                );
            }
        } else {
            self.state.fullscreen = false;
            set_dwm_rounded_corners(self.hwnd, true);

            if let Some(saved) = self.saved_fullscreen.take() {
                let restore_style = if self.hidden {
                    saved.style & !(WS_VISIBLE.0 as i32)
                } else {
                    saved.style | (WS_VISIBLE.0 as i32)
                };
                let swp = SWP_FRAMECHANGED
                    | SWP_NOZORDER
                    | SWP_NOOWNERZORDER
                    | if self.hidden {
                        SWP_NOACTIVATE
                    } else {
                        SET_WINDOW_POS_FLAGS(0)
                    };
                unsafe {
                    SetWindowLongW(self.hwnd, GWL_STYLE, restore_style);
                    SetWindowLongW(self.hwnd, GWL_EXSTYLE, saved.ex_style);
                    let _ = SetWindowPos(
                        self.hwnd,
                        None,
                        saved.rect.left,
                        saved.rect.top,
                        saved.rect.right - saved.rect.left,
                        saved.rect.bottom - saved.rect.top,
                        swp,
                    );
                }
            }
            self.apply_always_on_top(self.settings_store.get().always_on_top);
        }

        // WM_SIZE sent inside the calls above could not borrow the App: apply the real size now.
        self.sync_client_size();
        self.notify_state_changed();
    }

    /// Apply the real client size (after ShowWindow / SetWindowPos made while `self` is borrowed).
    fn sync_client_size(&mut self) {
        let mut rc = RECT::default();
        if unsafe { GetClientRect(self.hwnd, &mut rc) }.is_ok() {
            self.on_resize((rc.right - rc.left).max(0) as u32, (rc.bottom - rc.top).max(0) as u32);
        }
    }

    fn apply_always_on_top(&mut self, on_top: bool) {
        self.state.always_on_top = on_top;
        if self.state.fullscreen {
            return;
        }
        let z = if on_top { HWND_TOPMOST } else { HWND_NOTOPMOST };
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(z),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    fn retry_engine(&mut self) {
        if self.engine.is_some() {
            return;
        }
        match MpvEngine::new(
            self.video_hwnd.0 as isize,
            self.settings_store.get(),
            self.hwnd.0 as isize,
            WM_APP_MPV_WAKEUP,
        ) {
            Ok(eng) => {
                self.engine = Some(eng);
                self.sync_sub_margin();
                self.state.engine_ready = true;
                self.state.error = None;
                if let Some(pending) = self.current_file.clone() {
                    self.open_file(pending);
                } else {
                    self.notify_state_changed();
                }
            }
            Err(err) => {
                self.state.engine_ready = false;
                self.state.error = Some(err.user_message());
                self.notify_state_changed();
            }
        }
    }

    fn remove_recent(&mut self, path: impl AsRef<Path>) {
        if self.resume_store.remove_by_path(path.as_ref()) {
            self.save_resume_now();
            self.rebuild_recents();
            self.notify_state_changed();
        }
    }

    fn reveal_in_folder(&self) {
        if self.hidden {
            return;
        }
        let Some(ref path) = self.current_file else {
            return;
        };
        let params = format!("/select,\"{}\"", path.display());
        shell_execute_open("explorer.exe", Some(&params));
    }

    fn open_app_folder(&self) {
        if self.hidden {
            return;
        }
        if let Ok(exe) = env::current_exe() {
            if let Some(dir) = exe.parent() {
                let dir_str = dir.to_string_lossy();
                shell_execute_open(&dir_str, None);
            }
        }
    }

    fn save_window_bounds(&mut self) {
        let (rect, maximized) = if self.state.fullscreen {
            let r = self
                .saved_fullscreen
                .map(|s| s.rect)
                .unwrap_or(self.last_normal_rect);
            (r, true)
        } else {
            let max = unsafe { IsZoomed(self.hwnd).as_bool() };
            let r = if max || unsafe { IsIconic(self.hwnd).as_bool() } {
                self.last_normal_rect
            } else {
                let mut cur = RECT::default();
                if unsafe { GetWindowRect(self.hwnd, &mut cur) }.is_ok() {
                    cur
                } else {
                    self.last_normal_rect
                }
            };
            (r, max)
        };

        let w = (rect.right - rect.left).max(0) as u32;
        let h = (rect.bottom - rect.top).max(0) as u32;
        if w >= 320 && h >= 200 {
            let bounds = WindowBounds { x: rect.left, y: rect.top, width: w, height: h, maximized };
            self.settings_store.get_mut().set_bounds(self.music_window, bounds);
        }
        self.save_settings_now();
    }

    /// Subtitles drawn by the engine stay above the control bar, and keep the distance from the settings.
    fn sync_sub_margin(&mut self) {
        let h = self.ui_host.as_ref().map(|u| u.size_px().1).unwrap_or(720);
        let distance = (self.settings_store.get().subtitle_distance * h as f32 / 100.0) as u32;
        if let Some(ref mut engine) = self.engine {
            engine.set_sub_margin(self.state.sub_margin_px.max(distance), h);
        }
    }

    fn queue_live_resize(&mut self, width_px: u32, height_px: u32) {
        if width_px == 0 || height_px == 0 || unsafe { IsIconic(self.hwnd).as_bool() } {
            return;
        }
        if !self.state.fullscreen && unsafe { !IsZoomed(self.hwnd).as_bool() } {
            let mut rc = RECT::default();
            if unsafe { GetWindowRect(self.hwnd, &mut rc) }.is_ok() {
                self.last_normal_rect = rc;
            }
        }
        self.pending_resize = Some((width_px, height_px));
        if self.can_step_live_resize() {
            self.flush_live_resize(false);
        }
    }

    fn can_step_live_resize(&mut self) -> bool {
        if let Some(ref mut host) = self.ui_host {
            if host.frame_wait_handle().is_some() {
                return host.try_take_frame_token();
            }
        }
        self.clock.now_secs() - self.last_live_resize >= 0.015
    }

    fn flush_live_resize(&mut self, final_step: bool) {
        if let Some((w, h)) = self.pending_resize.take() {
            self.last_live_resize = self.clock.now_secs();
            self.apply_resize(w, h, final_step);
        } else if final_step {
            self.sync_sub_margin();
        }
    }

    fn on_resize(&mut self, width_px: u32, height_px: u32) {
        self.pending_resize = None;
        self.apply_resize(width_px, height_px, true);
    }

    fn apply_resize(&mut self, width_px: u32, height_px: u32, sync_subs: bool) {
        // A minimized window keeps its last picture and size, so it comes back at once.
        if width_px == 0 || height_px == 0 || unsafe { IsIconic(self.hwnd).as_bool() } {
            return;
        }
        let dpi = self.dpi();
        // Full screen and restore report the same size several times: do the heavy part once.
        let same = self
            .ui_host
            .as_ref()
            .is_some_and(|h| h.size_px() == (width_px, height_px) && (h.width_dip() - width_px as f32 * 96.0 / dpi).abs() < 0.01);
        if !same {
            unsafe {
                let _ = SetWindowPos(
                    self.video_hwnd,
                    None,
                    0,
                    0,
                    width_px as i32,
                    height_px as i32,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOREDRAW | SWP_NOCOPYBITS,
                );
            }
        }
        if let Some(ref mut host) = self.ui_host {
            if host.resize(width_px, height_px, dpi).is_err() {
                self.rebuild_ui_host();
            }
        }
        if let (false, Some(eng)) = (same, self.engine.as_mut()) {
            eng.set_view(width_px, height_px);
        }
        if !same && sync_subs {
            self.sync_sub_margin();
        }

        if !self.state.fullscreen && unsafe { !IsZoomed(self.hwnd).as_bool() && !IsIconic(self.hwnd).as_bool() } {
            let mut rc = RECT::default();
            if unsafe { GetWindowRect(self.hwnd, &mut rc) }.is_ok() {
                self.last_normal_rect = rc;
            }
        }
        if same {
            return;
        }

        let w_dip = width_px as f32 * 96.0 / dpi;
        let h_dip = height_px as f32 * 96.0 / dpi;
        self.dispatch_ui_event(UiEvent::Resize {
            width: w_dip,
            height: h_dip,
        });
        // Draw the new size in the same step (a resize drag runs its own modal loop, not ours).
        if self.is_visible() {
            self.paint_now(false);
        }
    }

    fn handle_setting_change(&mut self, lparam: LPARAM) {
        let mut theme_changed = false;
        if lparam.0 != 0 {
            let ptr = lparam.0 as *const u16;
            let mut len = 0usize;
            unsafe {
                while len < 64 && *ptr.add(len) != 0 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(ptr, len);
                let name = String::from_utf16_lossy(slice);
                if name.eq_ignore_ascii_case("ImmersiveColorSet") {
                    theme_changed = true;
                }
            }
        } else {
            theme_changed = true;
        }

        self.reduced_motion = read_reduced_motion();

        if theme_changed {
            let dark = registry::read_system_dark_mode();
            if dark != self.system_dark {
                self.system_dark = dark;
                set_dwm_dark_mode(self.hwnd, dark);
                self.dispatch_ui_event(UiEvent::SystemThemeChanged);
            }
        }
    }

    fn handle_pipe_requests(&mut self) {
        let reqs = match self.pipe.as_ref() {
            Some(p) => p.drain_requests(),
            None => return,
        };

        for req in reqs {
            let reply = self.execute_pipe_command(req.cmd);
            let _ = req.reply.send(reply);
        }
    }

    fn execute_pipe_command(&mut self, cmd: PipeCommand) -> String {
        match cmd {
            PipeCommand::Open(path) => {
                self.open_file(path);
                if let Some(ref err) = self.state.error {
                    serde_json::json!({ "ok": false, "error": err }).to_string()
                } else {
                    r#"{"ok":true}"#.to_string()
                }
            }
            PipeCommand::Pause => {
                self.execute_command_inner(Command::SetPaused { paused: true });
                r#"{"ok":true}"#.to_string()
            }
            PipeCommand::Play => {
                self.execute_command_inner(Command::SetPaused { paused: false });
                r#"{"ok":true}"#.to_string()
            }
            PipeCommand::SeekAbs(s) => {
                self.execute_command_inner(Command::SeekAbs {
                    seconds: s,
                    mode: SeekMode::Exact,
                });
                r#"{"ok":true}"#.to_string()
            }
            PipeCommand::SeekRel(s) => {
                self.execute_command_inner(Command::SeekRel {
                    seconds: s,
                    mode: SeekMode::Exact,
                });
                r#"{"ok":true}"#.to_string()
            }
            PipeCommand::State => {
                self.poll_engine();
                self.handle_music_events();
                match serde_json::to_value(&self.state) {
                    Ok(serde_json::Value::Object(mut map)) => {
                        map.insert("next_title".into(), serde_json::json!(self.next_title_cache));
                        map.insert("prev_title".into(), serde_json::json!(self.prev_title_cache));
                        let sleep_str = match self.sleep_inhibit {
                            SleepInhibit::Off => "off",
                            SleepInhibit::SystemOnly => "system",
                            SleepInhibit::DisplayAndSystem => "display",
                        };
                        map.insert("sleep_inhibit".into(), serde_json::json!(sleep_str));
                        map.insert("music_title".into(), serde_json::json!(self.music.track.title));
                        map.insert("music_artist".into(), serde_json::json!(self.music.track.artist));
                        map.insert("music_album".into(), serde_json::json!(self.music.track.album));
                        map.insert("music_cover_done".into(), serde_json::json!(self.music.cover_done));
                        map.insert(
                            "music_cover_size".into(),
                            serde_json::json!(self.music.cover.as_ref().map(|c| [c.width, c.height])),
                        );
                        map.insert(
                            "music_cover_colors".into(),
                            serde_json::json!(self.music.cover.as_ref().map(|c| c.colors)),
                        );
                        map.insert(
                            "music_spectrum_secs".into(),
                            serde_json::json!(self
                                .music
                                .spectrum
                                .as_ref()
                                .map(|s| s.seconds())
                                .unwrap_or(0.0)),
                        );
                        map.insert(
                            "music_playlist_tags".into(),
                            serde_json::json!(self.music.tracks.len()),
                        );
                        serde_json::Value::Object(map).to_string()
                    }
                    _ => r#"{"ok":false,"error":"serialize failed"}"#.to_string(),
                }
            }
            PipeCommand::Tracks => {
                self.poll_engine();
                serde_json::json!({
                    "audio": self.state.audio_tracks,
                    "subtitles": self.state.subtitle_tracks,
                    "sub_delay": self.state.sub_delay,
                    "sub_delay_top": self.state.sub_delay_top,
                    "selected_bottom": self.state.selected_subtitle_in(SubSlot::Bottom).map(|t| t.id),
                    "selected_top": self.state.selected_subtitle_in(SubSlot::Top).map(|t| t.id),
                })
                .to_string()
            }
            PipeCommand::Sub(id) => {
                self.execute_command_inner(Command::SelectSub { id });
                r#"{"ok":true}"#.to_string()
            }
            PipeCommand::SubTop(id) => {
                self.execute_command_inner(Command::SelectSubIn {
                    slot: SubSlot::Top,
                    id,
                });
                r#"{"ok":true}"#.to_string()
            }
            PipeCommand::SubAdd { slot, path } => match self.add_sub_file_in(slot, path) {
                Ok(()) => r#"{"ok":true}"#.to_string(),
                Err(e) => serde_json::json!({ "ok": false, "error": e }).to_string(),
            },
            PipeCommand::Swap => {
                self.execute_command_inner(Command::SwapSubs);
                r#"{"ok":true}"#.to_string()
            }
            PipeCommand::SubDelay { slot, seconds } => {
                self.execute_command_inner(Command::SetSubDelayIn { slot, seconds });
                r#"{"ok":true}"#.to_string()
            }
            PipeCommand::AudioAdd(path) => match self.add_audio_file(path) {
                Ok(()) => r#"{"ok":true}"#.to_string(),
                Err(e) => serde_json::json!({"ok": false, "error": e}).to_string(),
            },
            PipeCommand::Fit(i) => {
                let mut s = self.settings_store.get().clone();
                s.video_fit = rust_video_player::core::settings::VIDEO_FITS[i.min(3)].to_string();
                self.execute_command_inner(Command::UpdateSettings { settings: s });
                r#"{"ok":true}"#.to_string()
            }
            PipeCommand::SubText => serde_json::json!({"bottom": self.sub_text[0], "top": self.sub_text[1]}).to_string(),
            PipeCommand::Audio(id) => {
                self.execute_command_inner(Command::SelectAudio { id });
                r#"{"ok":true}"#.to_string()
            }
            PipeCommand::Next => {
                self.execute_command_inner(Command::Next);
                r#"{"ok":true}"#.to_string()
            }
            PipeCommand::Prev => {
                self.execute_command_inner(Command::Prev);
                r#"{"ok":true}"#.to_string()
            }
            PipeCommand::PlayMode(mode) => {
                self.execute_command_inner(Command::SetPlayMode { mode });
                serde_json::json!({ "ok": true, "play_mode": self.state.play_mode }).to_string()
            }
            PipeCommand::Close => {
                self.execute_command_inner(Command::CloseVideo);
                r#"{"ok":true}"#.to_string()
            }
            PipeCommand::PlMove { from, to } => {
                self.execute_command_inner(Command::PlaylistMove { from, to });
                r#"{"ok":true}"#.to_string()
            }
            PipeCommand::PlSort => {
                self.execute_command_inner(Command::PlaylistSort);
                r#"{"ok":true}"#.to_string()
            }
            PipeCommand::PlPlay(index) => {
                self.execute_command_inner(Command::PlayPlaylistIndex { index });
                r#"{"ok":true}"#.to_string()
            }
            PipeCommand::PlList => {
                serde_json::json!({
                    "index": self.state.playlist_index,
                    "count": self.playlist_titles_cache.len(),
                    "items": self.playlist_titles_cache,
                    "next": self.next_title_cache,
                    "prev": self.prev_title_cache,
                })
                .to_string()
            }
            PipeCommand::Sync(slot) => {
                self.execute_command_inner(Command::SubsAutoSync { slot });
                r#"{"ok":true}"#.to_string()
            }
            PipeCommand::SyncUndo(slot) => {
                self.execute_command_inner(Command::SubsUndoSync { slot });
                r#"{"ok":true}"#.to_string()
            }
            PipeCommand::SyncCancel => {
                self.execute_command_inner(Command::SubsCancelSync);
                r#"{"ok":true}"#.to_string()
            }
            PipeCommand::SyncState => {
                self.handle_subs_events();
                self.poll_engine();
                self.serialize_sync_state()
            }
            PipeCommand::SubSearch => {
                self.execute_command_inner(Command::SubsSearch);
                r#"{"ok":true}"#.to_string()
            }
            PipeCommand::SubDl { index, slot } => {
                self.execute_command_inner(Command::SubsDownload { index, slot });
                r#"{"ok":true}"#.to_string()
            }
            PipeCommand::SubAccept => {
                self.execute_command_inner(Command::SubsAcceptSuggestion);
                r#"{"ok":true}"#.to_string()
            }
            PipeCommand::Vol(v) => {
                self.execute_command_inner(Command::SetVolume { volume: v });
                r#"{"ok":true}"#.to_string()
            }
            PipeCommand::Speed(s) => {
                self.execute_command_inner(Command::SetSpeed { speed: s });
                r#"{"ok":true}"#.to_string()
            }
            PipeCommand::Resize(w, h) => {
                unsafe {
                    let _ = SetWindowPos(
                        self.hwnd,
                        None,
                        0,
                        0,
                        w,
                        h,
                        SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOMOVE,
                    );
                }
                self.sync_client_size();
                serde_json::json!({ "ok": true }).to_string()
            }
            PipeCommand::Fullscreen(flag) => {
                match flag {
                    Some(v) => self.set_fullscreen(v),
                    None => self.set_fullscreen(!self.state.fullscreen),
                }
                serde_json::json!({ "ok": true, "fullscreen": self.state.fullscreen }).to_string()
            }
            PipeCommand::Shot { path, window } => match self.engine.as_mut() {
                Some(eng) => match eng.screenshot(&path, window) {
                    Ok(()) => serde_json::json!({
                        "ok": true,
                        "path": path.to_string_lossy()
                    })
                    .to_string(),
                    Err(e) => serde_json::json!({ "ok": false, "error": e }).to_string(),
                },
                None => r#"{"ok":false,"error":"engine not loaded"}"#.to_string(),
            },
            PipeCommand::UiShot(path) => {
                let Some(mut host) = self.ui_host.take() else {
                    return r#"{"ok":false,"error":"ui host unavailable"}"#.to_string();
                };
                let now = self.clock.now_secs();
                let mut ui = std::mem::replace(&mut self.ui, Box::new(crate::ui_api::NullUi));
                let data = self.build_ui_data();
                let res = host.render_to_png(&path, ui.as_mut(), &self.state, data, now);
                self.ui = ui;
                self.ui_host = Some(host);
                match res {
                    Ok(()) => serde_json::json!({
                        "ok": true,
                        "path": path.to_string_lossy()
                    })
                    .to_string(),
                    Err(e) => serde_json::json!({ "ok": false, "error": e }).to_string(),
                }
            }
            PipeCommand::Key { vk, scan, mods } => {
                let n = self.dispatch_ui_event(UiEvent::Key {
                    vk,
                    scan,
                    mods,
                    repeat: false,
                });
                serde_json::json!({ "ok": true, "commands": n }).to_string()
            }
            PipeCommand::Click { x, y } => {
                let mut n = self.dispatch_ui_event(UiEvent::MouseMove { x, y });
                n += self.dispatch_ui_event(UiEvent::MouseDown {
                    x,
                    y,
                    button: MouseButton::Left,
                    mods: Modifiers::NONE,
                });
                n += self.dispatch_ui_event(UiEvent::MouseUp {
                    x,
                    y,
                    button: MouseButton::Left,
                    mods: Modifiers::NONE,
                });
                serde_json::json!({ "ok": true, "commands": n }).to_string()
            }
            PipeCommand::MouseDown { x, y } => {
                let mut n = self.dispatch_ui_event(UiEvent::MouseMove { x, y });
                n += self.dispatch_ui_event(UiEvent::MouseDown {
                    x,
                    y,
                    button: MouseButton::Left,
                    mods: Modifiers::NONE,
                });
                serde_json::json!({ "ok": true, "commands": n }).to_string()
            }
            PipeCommand::MouseUp { x, y } => {
                let mut n = self.dispatch_ui_event(UiEvent::MouseMove { x, y });
                n += self.dispatch_ui_event(UiEvent::MouseUp {
                    x,
                    y,
                    button: MouseButton::Left,
                    mods: Modifiers::NONE,
                });
                serde_json::json!({ "ok": true, "commands": n }).to_string()
            }
            PipeCommand::Move { x, y } => {
                let n = self.dispatch_ui_event(UiEvent::MouseMove { x, y });
                serde_json::json!({ "ok": true, "commands": n }).to_string()
            }
            PipeCommand::Wheel { x, y, notches } => {
                let n = self.dispatch_ui_event(UiEvent::Wheel {
                    x,
                    y,
                    delta: notches,
                    mods: Modifiers::NONE,
                });
                serde_json::json!({ "ok": true, "commands": n }).to_string()
            }
            PipeCommand::Rect => {
                let mut wr = RECT::default();
                let mut cr = RECT::default();
                let style = unsafe { GetWindowLongW(self.hwnd, GWL_STYLE) as u32 };
                let _ = unsafe { GetWindowRect(self.hwnd, &mut wr) };
                let _ = unsafe { GetClientRect(self.hwnd, &mut cr) };
                let mon = monitor_full_rect_for_hwnd(self.hwnd);
                let work = monitor_work_rect_for_hwnd(self.hwnd);
                serde_json::json!({
                    "window": [wr.left, wr.top, wr.right, wr.bottom],
                    "client": [cr.right - cr.left, cr.bottom - cr.top],
                    "monitor": [mon.left, mon.top, mon.right, mon.bottom],
                    "work": [work.left, work.top, work.right, work.bottom],
                    "normal": [self.last_normal_rect.left, self.last_normal_rect.top, self.last_normal_rect.right, self.last_normal_rect.bottom],
                    "style": style,
                    "fullscreen": self.state.fullscreen,
                    "popup": (style & WS_POPUP.0) != 0,
                    "ws_maximize": (style & WS_MAXIMIZE.0) != 0,
                    "iconic": unsafe { IsIconic(self.hwnd).as_bool() },
                    "hwnd": self.hwnd.0 as isize,
                })
                .to_string()
            }
            PipeCommand::UpdateCheck => {
                self.execute_command_inner(Command::UpdateCheck);
                r#"{"ok":true}"#.to_string()
            }
            PipeCommand::UpdateInstall => {
                self.execute_command_inner(Command::UpdateInstall);
                r#"{"ok":true}"#.to_string()
            }
            PipeCommand::UpdateState => {
                self.handle_update_events();
                self.serialize_update_state()
            }
            PipeCommand::Quit => {
                self.quit_requested = true;
                unsafe {
                    let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                r#"{"ok":true}"#.to_string()
            }
        }
    }

    /// Execute non-modal commands directly on `&mut self`.
    /// Modal / re-entrant Win32 commands (`OpenDialog`, `AddSubDialog`, `WindowStartDrag`)
    /// are handled by `drain_pending_commands` outside the `RefCell` borrow.
    fn execute_command_inner(&mut self, cmd: Command) {
        match cmd {
            Command::OpenFile { path } => self.open_file(path),
            Command::TogglePause => {
                let next = !self.state.paused;
                self.state.paused = next;
                if let Some(ref mut eng) = self.engine {
                    eng.set_paused(next);
                }
                if next {
                    self.save_current_resume(true);
                    if self.maybe_install_ready_update() {
                        return;
                    }
                }
                self.update_sleep_inhibition();
                self.notify_state_changed();
            }
            Command::SetPaused { paused } => {
                self.state.paused = paused;
                if let Some(ref mut eng) = self.engine {
                    eng.set_paused(paused);
                }
                if paused {
                    self.save_current_resume(true);
                }
                self.update_sleep_inhibition();
                self.notify_state_changed();
            }
            Command::SeekAbs { seconds, mode } => {
                if let Some(ref mut eng) = self.engine {
                    eng.seek_abs(seconds, mode);
                }
                self.state.position = seconds.max(0.0);
                self.update_lrc_line();
                self.sync_smtc(true);
                self.notify_state_changed();
            }
            Command::SeekRel { seconds, mode } => {
                if let Some(ref mut eng) = self.engine {
                    eng.seek_rel(seconds, mode);
                }
            }
            Command::FrameStep { forward } => {
                if self.state.paused {
                    if let Some(ref mut eng) = self.engine {
                        eng.frame_step(forward);
                    }
                }
            }
            Command::SetVolume { volume } => {
                let v = clamp_volume(volume);
                self.state.volume = v;
                if self.state.music {
                    self.settings_store.get_mut().music_volume = v;
                    self.schedule_settings_save();
                } else if let Some(ref path) = self.current_file {
                    let def = self.settings_store.get().volume;
                    self.volume_store.record(path, v, def);
                    if self.volume_store.is_dirty() {
                        self.schedule_volume_save();
                    }
                }
                if let Some(ref mut eng) = self.engine {
                    eng.set_volume(v);
                }
                self.notify_state_changed();
            }
            Command::AdjustVolume { delta } => {
                let v = clamp_volume(self.state.volume + delta);
                self.state.volume = v;
                if self.state.music {
                    self.settings_store.get_mut().music_volume = v;
                    self.schedule_settings_save();
                } else if let Some(ref path) = self.current_file {
                    let def = self.settings_store.get().volume;
                    self.volume_store.record(path, v, def);
                    if self.volume_store.is_dirty() {
                        self.schedule_volume_save();
                    }
                }
                if let Some(ref mut eng) = self.engine {
                    eng.set_volume(v);
                }
                self.notify_state_changed();
            }
            Command::ToggleMute => {
                let next = !self.state.muted;
                self.state.muted = next;
                self.settings_store.get_mut().muted = next;
                self.schedule_settings_save();
                if let Some(ref mut eng) = self.engine {
                    eng.set_muted(next);
                }
                self.notify_state_changed();
            }
            Command::SetMuted { muted } => {
                self.state.muted = muted;
                self.settings_store.get_mut().muted = muted;
                self.schedule_settings_save();
                if let Some(ref mut eng) = self.engine {
                    eng.set_muted(muted);
                }
                self.notify_state_changed();
            }
            Command::SetSpeed { speed } => {
                let s = clamp_speed(speed);
                self.state.speed = s;
                if let Some(ref mut eng) = self.engine {
                    eng.set_speed(s);
                }
                self.remember_look();
                self.notify_state_changed();
            }
            Command::AdjustSpeed { delta } => {
                let s = clamp_speed(self.state.speed + delta);
                self.state.speed = s;
                if let Some(ref mut eng) = self.engine {
                    eng.set_speed(s);
                }
                self.remember_look();
                self.notify_state_changed();
            }
            Command::ResetSpeed => {
                self.state.speed = 1.0;
                if let Some(ref mut eng) = self.engine {
                    eng.set_speed(1.0);
                }
                self.remember_look();
                self.notify_state_changed();
            }
            Command::ToggleFullscreen => {
                self.set_fullscreen(!self.state.fullscreen);
            }
            Command::SetFullscreen { fullscreen } => {
                self.set_fullscreen(fullscreen);
            }
            Command::SelectSub { id } => {
                self.select_sub_in(SubSlot::Bottom, id);
            }
            Command::SelectSubIn { slot, id } => {
                self.select_sub_in(slot, id);
            }
            Command::CycleSub => {
                let target = self.state.next_subtitle_cycle_target();
                self.select_sub_in(SubSlot::Bottom, target);
            }
            Command::AddSubFile { path } => {
                let _ = self.add_sub_file_in(SubSlot::Bottom, path);
            }
            Command::AddSubFileIn { slot, path } => {
                let _ = self.add_sub_file_in(slot, path);
            }
            Command::AddAudioFile { path } => {
                if self.current_file.is_none() || self.state.music {
                    self.open_file_internal(path, None, false, false, OpenNav::ManualPick);
                } else {
                    let _ = self.add_audio_file(path);
                }
            }
            Command::SwapSubs => {
                self.swap_subs();
            }
            Command::SelectAudio { id } => {
                if let Some(ref mut eng) = self.engine {
                    eng.select_audio(id);
                }
            }
            Command::CycleAudio => {
                if let Some(target) = self.state.next_audio_cycle_target() {
                    if let Some(ref mut eng) = self.engine {
                        eng.select_audio(target);
                    }
                }
            }
            Command::Next => {
                if self.state.music {
                    self.step_music_next();
                } else if let Some(next_path) = self.playlist.next_path().map(Path::to_path_buf) {
                    self.open_file_internal(next_path, None, false, false, OpenNav::Stepped);
                }
            }
            Command::Prev => {
                if self.state.music {
                    self.step_music_prev();
                } else if let Some(prev_path) = self.playlist.prev_path().map(Path::to_path_buf) {
                    self.open_file_internal(prev_path, None, false, false, OpenNav::Stepped);
                }
            }
            Command::PlayPlaylistIndex { index } => {
                if let Some(p) = self.playlist.get(index).map(Path::to_path_buf) {
                    self.open_file_internal(p, None, false, false, OpenNav::ManualPick);
                }
            }
            Command::PlaylistMove { from, to } => {
                if self.playlist.move_item(from, to) {
                    if let Some(dir) = self.playlist.folder().map(Path::to_path_buf) {
                        if let Some(bytes) = self.playlist_orders.set_order_for_in_memory(
                            &dir,
                            self.playlist.is_music(),
                            self.playlist.file_names(),
                        ) {
                            disk_job(DiskJob::Write(
                                self.playlist_orders.path().to_path_buf(),
                                bytes,
                            ));
                        }
                    }
                    if self.state.music {
                        self.play_order
                            .sync_playlist(self.playlist.items(), self.playlist.current_index());
                        self.rebuild_music_playlist_tracks();
                    }
                    self.rebuild_playlist_titles();
                    self.sync_playlist_state();
                    self.notify_state_changed();
                }
            }
            Command::PlaylistSort => {
                self.playlist.sort_natural();
                if let Some(dir) = self.playlist.folder().map(Path::to_path_buf) {
                    if let Some(bytes) = self
                        .playlist_orders
                        .forget_folder_for_in_memory(&dir, self.playlist.is_music())
                    {
                        disk_job(DiskJob::Write(
                            self.playlist_orders.path().to_path_buf(),
                            bytes,
                        ));
                    }
                }
                if self.state.music {
                    self.play_order
                        .sync_playlist(self.playlist.items(), self.playlist.current_index());
                    self.rebuild_music_playlist_tracks();
                }
                self.rebuild_playlist_titles();
                self.sync_playlist_state();
                self.notify_state_changed();
            }
            Command::SetSubMargin { margin_px } => {
                if self.state.sub_margin_px != margin_px {
                    self.state.sub_margin_px = margin_px;
                    self.sync_sub_margin();
                }
            }
            Command::SetSubDelay { seconds } => {
                self.set_sub_delay_in(SubSlot::Bottom, seconds);
            }
            Command::SetSubDelayIn { slot, seconds } => {
                self.set_sub_delay_in(slot, seconds);
            }
            Command::AdjustSubDelay { delta } => {
                self.adjust_sub_delay_in(SubSlot::Bottom, delta);
            }
            Command::AdjustSubDelayIn { slot, delta } => {
                self.adjust_sub_delay_in(slot, delta);
            }
            Command::SetTheme { theme_id } => {
                self.settings_store.get_mut().theme_id = theme_id;
                self.save_settings_now();
                self.state.theme = self.settings_store.get().theme_id.clone();
                self.notify_state_changed();
            }
            Command::UpdateSettings { settings } => {
                self.apply_updated_settings(settings);
            }
            Command::ToggleAlwaysOnTop => {
                let next = !self.settings_store.get().always_on_top;
                self.settings_store.get_mut().always_on_top = next;
                self.save_settings_now();
                self.apply_always_on_top(next);
                self.notify_state_changed();
            }
            Command::CloseVideo => {
                self.close_video();
            }
            Command::RevealInFolder => {
                self.reveal_in_folder();
            }
            Command::RemoveRecent { path } => {
                self.remove_recent(&path);
            }
            Command::WindowMinimize => unsafe {
                let _ = ShowWindow(self.hwnd, SW_MINIMIZE);
            },
            Command::WindowToggleMaximize => {
                self.set_fullscreen(!self.state.fullscreen);
            }
            Command::WindowClose | Command::Quit => {
                self.quit_requested = true;
                unsafe {
                    let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
            Command::OpenAppFolder => {
                self.open_app_folder();
            }
            Command::SubsSearch => {
                if self.state.music {
                    return;
                }
                if let Some(ref vp) = self.current_file.clone() {
                    let langs = normalize_langs(&self.settings_store.get().preferred_sub_langs);
                    if !self.online.notes.is_empty() || matches!(self.online.search, SearchState::Failed(_)) {
                        self.subs.invalidate_cache(vp, &langs);
                    }
                }
                self.start_online_search(false);
            }
            Command::SubsDownload { index, slot } => {
                if !self.state.music {
                    self.start_online_download(index, slot);
                }
            }
            Command::SubsToggleLang { lang } => {
                self.toggle_sub_lang(lang);
            }
            Command::SubsAcceptSuggestion => {
                if self.state.music {
                    return;
                }
                if let Some(idx) = self.online.suggestion.take() {
                    let slot = if self.state.selected_subtitle().is_some() {
                        SubSlot::Top
                    } else {
                        SubSlot::Bottom
                    };
                    self.start_online_download(idx, slot);
                }
            }
            Command::SubsDismissSuggestion => {
                if self.online.suggestion.take().is_some() {
                    self.notify_state_changed();
                }
            }
            Command::SubsAutoSync { slot } => {
                if !self.state.music {
                    self.start_auto_sync(slot, None);
                }
            }
            Command::SubsCancelSync => {
                self.subs.cancel_sync();
                self.online.sync = SyncState::Idle;
                self.notify_state_changed();
            }
            Command::SubsUndoSync { slot } => {
                self.undo_auto_sync(slot);
            }
            Command::RetryEngine => {
                self.retry_engine();
            }
            Command::Screenshot { path } => {
                if let Some(ref mut eng) = self.engine {
                    let _ = eng.screenshot(&path, false);
                }
            }
            Command::ClearError => {
                if self.state.error.is_some() {
                    self.state.error = None;
                    self.notify_state_changed();
                }
            }
            Command::UpdateCheck => {
                if !self.update.is_enabled() {
                    self.update_view.phase = UpdatePhase::Off;
                    self.notify_state_changed();
                } else if !matches!(
                    self.update_view.phase,
                    UpdatePhase::Checking
                        | UpdatePhase::Downloading(_)
                        | UpdatePhase::Installing
                ) {
                    self.update_view.phase = UpdatePhase::Checking;
                    self.notify_state_changed();
                    self.update.request_check();
                }
            }
            Command::UpdateInstall => {
                if matches!(self.update_view.phase, UpdatePhase::Ready) {
                    self.update_view.other_open = !self.alone();
                    self.notify_state_changed();
                    let _ = self.maybe_install_ready_update();
                } else if matches!(
                    self.update_view.phase,
                    UpdatePhase::Available | UpdatePhase::Failed(_)
                ) {
                    if let Some(offer) = self.update.active_offer().cloned() {
                        self.update_view.phase = UpdatePhase::Downloading(0.0);
                        self.notify_state_changed();
                        self.update.request_download(offer);
                    }
                }
            }
            Command::SetPlayMode { mode } => {
                self.state.play_mode = mode;
                self.settings_store.get_mut().play_mode = mode;
                self.save_settings_now();
                if self.state.music {
                    self.play_order
                        .set_mode(mode, self.playlist.items(), self.playlist.current_index());
                    self.sync_music_loop_file();
                    self.sync_playlist_state();
                } else {
                    self.play_order.set_mode(mode, &[], None);
                }
                self.notify_state_changed();
            }
            Command::SetVideoTransform {
                zoom,
                scale_x,
                scale_y,
            } => {
                if self.state.music {
                    return;
                }
                let z = clamp_video_scale(zoom);
                let sx = clamp_video_scale(scale_x);
                let sy = clamp_video_scale(scale_y);
                self.state.video_zoom = z;
                self.state.video_scale_x = sx;
                self.state.video_scale_y = sy;
                let view = self.ui_host.as_ref().map(|h| h.size_px());
                if let Some(ref mut eng) = self.engine {
                    if let Some((w, h)) = view {
                        eng.set_view(w, h);
                    }
                    eng.set_video_transform(z, sx, sy);
                }
                self.remember_look();
                self.notify_state_changed();
            }
            // Handled outside RefCell borrow by `drain_pending_commands`.
            Command::OpenDialog
            | Command::AddSubDialog
            | Command::AddSubDialogIn { .. }
            | Command::AddAudioDialog
            | Command::ChangeFolder
            | Command::WindowStartDrag => {}
        }
    }

    fn apply_updated_settings(&mut self, next: Settings) {
        let old_default_vol = self.settings_store.get().volume;
        let old_music_vol = self.settings_store.get().music_volume;
        let old_play_mode = self.settings_store.get().play_mode;
        let old_fit = self.settings_store.get().video_fit.clone();
        self.settings_store.replace(next);
        self.save_settings_now();
        if old_fit != self.settings_store.get().video_fit {
            self.remember_look();
        }
        let saved = self.settings_store.get().clone();

        self.state.theme = saved.theme_id.clone();
        self.state.muted = saved.muted;
        if self.state.music {
            if (old_music_vol - saved.music_volume).abs() >= 0.5 {
                self.state.volume = saved.music_volume;
                if let Some(ref mut eng) = self.engine {
                    eng.set_volume(saved.music_volume);
                }
            }
        } else if (old_default_vol - saved.volume).abs() >= 0.5 {
            let has_override = self
                .current_file
                .as_deref()
                .is_some_and(|p| self.volume_store.lookup(p).is_some());
            if !has_override {
                self.state.volume = saved.volume;
                if let Some(ref mut eng) = self.engine {
                    eng.set_volume(saved.volume);
                }
            }
        }
        if old_play_mode != saved.play_mode {
            self.state.play_mode = saved.play_mode;
            if self.state.music {
                self.play_order.set_mode(
                    saved.play_mode,
                    self.playlist.items(),
                    self.playlist.current_index(),
                );
                self.sync_music_loop_file();
                self.sync_playlist_state();
            } else {
                self.play_order.set_mode(saved.play_mode, &[], None);
            }
        }
        self.apply_always_on_top(saved.always_on_top);
        if let Some(ref mut eng) = self.engine {
            eng.apply_settings(&saved);
        }
        self.sync_sub_margin();
        self.notify_state_changed();
    }
}

/// Public entry point called from `main.rs` after CLI/single-instance/OLE/DPI setup.
pub fn run(
    initial_path: Option<PathBuf>,
    music_window: bool,
    hidden: bool,
    after_update: bool,
    ui: Box<dyn Ui>,
    mpv_api: mpsc::Receiver<Result<MpvApi, LoadError>>,
) -> i32 {
    let hinstance = match unsafe { GetModuleHandleW(PCWSTR::null()) } {
        Ok(h) => HINSTANCE(h.0),
        Err(_) => return 1,
    };

    let arrow_cursor = unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default();
    let black_brush = HBRUSH(unsafe { GetStockObject(BLACK_BRUSH) }.0);

    register_window_classes(hinstance, arrow_cursor, black_brush);

    let data_root = data_dir();
    // Clean up any downloaded installer from a previous update.
    let alone = !instance::joined() || instance::find(!music_window).is_none();
    if alone {
        crate::update::clean_update_dir(&data_root);
    }
    if after_update && alone {
        let dir_later = data_root.clone();
        let _ = thread::Builder::new()
            .name("rvp-upd-clean".into())
            .spawn(move || {
                thread::sleep(std::time::Duration::from_secs(2));
                crate::update::clean_update_dir(&dir_later);
            });
    }
    let after_state = if after_update {
        crate::update::take_after_update(&data_root)
    } else {
        None
    };

    let settings_store = SettingsStore::load_from_dir(&data_root);
    let resume_store = ResumeStore::load_from_dir(&data_root);
    let volume_store = VolumeStore::load_from_dir(&data_root);
    let look_store = LookStore::load_from_dir(&data_root);
    let playlist_orders = PlaylistOrderStore::load_from_dir(&data_root);

    let bounds_override = after_state.as_ref().and_then(|a| {
        let [l, t, r, b] = a.rect?;
        let w = (r - l).max(0) as u32;
        let h = (b - t).max(0) as u32;
        (w >= 320 && h >= 200).then_some(WindowBounds {
            x: l,
            y: t,
            width: w,
            height: h,
            maximized: a.fullscreen,
        })
    });
    let (init_rect, mut init_fullscreen) =
        compute_initial_window_rect(bounds_override.or(settings_store.get().bounds(music_window)), music_window);
    if let Some(ref a) = after_state {
        init_fullscreen = a.fullscreen;
    }
    let main_class_w = to_wide_null(MAIN_WINDOW_CLASS);
    let title_w = to_wide_null("RPlayer");

    let hwnd = match unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(main_class_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            init_rect.left,
            init_rect.top,
            init_rect.right - init_rect.left,
            init_rect.bottom - init_rect.top,
            None,
            None,
            Some(hinstance),
            None,
        )
    } {
        Ok(h) => h,
        Err(_) => return 1,
    };

    instance::mark(hwnd, music_window);
    if music_window {
        taskbar::set_identity(hwnd, true);
    }

    let mut client_rc = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut client_rc) };
    let client_w = (client_rc.right - client_rc.left).max(1) as u32;
    let client_h = (client_rc.bottom - client_rc.top).max(1) as u32;

    let video_class_w = to_wide_null(VIDEO_WINDOW_CLASS);
    let empty_w = to_wide_null("");
    let video_hwnd = match unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(video_class_w.as_ptr()),
            PCWSTR(empty_w.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_DISABLED,
            0,
            0,
            client_w as i32,
            client_h as i32,
            Some(hwnd),
            None,
            Some(hinstance),
            None,
        )
    } {
        Ok(h) => h,
        Err(_) => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return 1;
        }
    };

    let system_dark = registry::read_system_dark_mode();
    set_dwm_dark_mode(hwnd, system_dark);
    set_dwm_rounded_corners(hwnd, true);
    extend_dwm_frame_shadow(hwnd);

    let dpi = {
        let d = unsafe { GetDpiForWindow(hwnd) };
        if d == 0 { 96.0 } else { d as f32 }
    };

    // libmpv and our own D3D device start side by side. With a video to open, the video output opens now too.
    let preopen_vo = initial_path
        .as_ref()
        .is_some_and(|p| !is_audio_path(p))
        || after_state
            .as_ref()
            .and_then(|a| a.path.as_deref())
            .is_some_and(|p| !is_audio_path(Path::new(p)));
    let engine_job = {
        let settings = settings_store.get().clone();
        let cache = shader_cache_dir(&data_root);
        let (video, owner) = (video_hwnd.0 as isize, hwnd.0 as isize);
        thread::Builder::new().name("rvp-engine".into()).spawn(move || {
            prune_cache_dir(&cache, 16 * 1024 * 1024, 400);
            MpvEngine::new_with_options(mpv_api.recv().ok(), video, &settings, owner, WM_APP_MPV_WAKEUP, Some(&cache), preopen_vo)
        })
    };
    let ui_host = UiHost::new(hwnd, client_w, client_h, dpi).ok();

    let mut state = PlayerState::default();
    state.volume = settings_store.get().volume;
    state.muted = settings_store.get().muted;
    state.always_on_top = settings_store.get().always_on_top;
    state.theme = settings_store.get().theme_id.clone();
    state.play_mode = settings_store.get().play_mode;
    let init_play_mode = state.play_mode;

    let engine = match engine_job.map_err(|_| EngineError::InitFailed).and_then(|j| j.join().unwrap_or(Err(EngineError::InitFailed))) {
        Ok(eng) => {
            state.engine_ready = true;
            Some(eng)
        }
        Err(err) => {
            state.engine_ready = false;
            state.error = Some(err.user_message());
            None
        }
    };

    let pipe = PipeServer::start_from_env(hwnd, WM_APP_PIPE_REQ);
    let subs = SubsService::new(hwnd, WM_APP_SUBS_EVENT, data_root.clone());
    let online = OnlineSubs {
        ..OnlineSubs::default()
    };
    let update = UpdateService::new(hwnd, WM_APP_UPDATE_EVENT, data_root.clone());
    let update_view = update.initial_view();
    let music_svc = MusicService::new(hwnd, WM_APP_MUSIC_EVENT);
    let smtc = SmtcService::new(hwnd, WM_APP_SMTC_EVENT, hidden);
    Touchpad::listen(hwnd);

    let app_cell = Box::new(RefCell::new(App {
        hwnd,
        music_window,
        handed_off: false,
        taskbar: Taskbar::default(),
        iconic_bitmap: false,
        iconic_schedule: IconicThumbSchedule::default(),
        iconic_snapshot: IconicSnapshot::default(),
        iconic_frame: IconicFrameCache::default(),
        video_hwnd,
        hidden,
        clock: MonotonicClock::new(),
        arrow_cursor,
        ui,
        ui_host,
        engine,
        pipe,
        state,
        keymap: Keymap::default_keymap(),
        settings_store,
        resume_store,
        volume_store,
        look_store,
        periodic_saver: PeriodicSaver::default(),
        playlist: FolderPlaylist::default(),
        play_order: MusicPlayOrder::new(init_play_mode),
        playlist_orders,
        playlist_titles_cache: Vec::new(),
        data_root,
        current_file: None,
        current_file_size: 0,
        recents_cache: Vec::new(),
        next_title_cache: None,
        prev_title_cache: None,
        resumed_at: None,
        open_serial: 0,
        pending_fit_to_video: false,
        system_dark,
        reduced_motion: read_reduced_motion(),
        window_focused: !hidden,
        online,
        subs,
        update_view,
        update,
        update_installing: false,
        file_loaded_for_open: false,
        scan_done_for_open: false,
        suggestion_checked_for_open: false,
        manual_search_started_for_open: false,
        discovered_sub_langs: Vec::new(),
        last_normal_rect: init_rect,
        saved_fullscreen: None,
        mouse_tracking_client: false,
        mouse_tracking_nc: false,
        pressed_nc_button: None,
        last_paint: PaintResult::default(),
        dirty: true,
        wake_timer_target: None,
        sleep_inhibit: SleepInhibit::Off,
        quit_requested: false,
        scan_queue: Arc::new(Mutex::new(VecDeque::new())),
        pending_subs: Vec::new(),
        explicit_sub_for_open: None,
        pending_audio: Vec::new(),
        downloaded: Default::default(),
        sub_text: Default::default(),
        music: MusicView::default(),
        music_svc,
        smtc,
        touchpad: Touchpad::default(),
        music_folder_serial: 0,
        music_folder_key: None,
        music_tags_cache: HashMap::new(),
        music_tags_dispatched: HashSet::new(),
        lrc: None,
        music_last_dir_prev: false,
        music_error_before_scan: false,
        modal_depth: 0,
        in_sizemove: false,
        pending_resize: None,
        last_live_resize: 0.0,
        settings_dirty: false,
        volume_dirty: false,
        pending_commands: VecDeque::new(),
        ole_drop_registered: false,
    }));

    let app_ptr = Box::into_raw(app_cell);
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app_ptr as isize);
    }

    // Trigger WM_NCCALCSIZE so the custom frameless client area takes effect immediately.
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }

    {
        let mut app = unsafe { (*app_ptr).borrow_mut() };
        app.rebuild_recents();
        let on_top = app.settings_store.get().always_on_top;
        app.apply_always_on_top(on_top);
        let (w_dip, h_dip) = app
            .ui_host
            .as_ref()
            .map(|h| (h.width_dip(), h.height_dip()))
            .unwrap_or((DEFAULT_WIDTH_DIP, DEFAULT_HEIGHT_DIP));
        app.dispatch_ui_event(UiEvent::Resize {
            width: w_dip,
            height: h_dip,
        });
        if init_fullscreen {
            app.set_fullscreen(true);
        }
        if let Some(path) = initial_path {
            app.open_file(path);
        } else if let Some(after) = after_state {
            if let Some(p) = after.path {
                let pb = PathBuf::from(p);
                if pb.is_file() {
                    app.open_file_with_opts(pb, Some(after.position), true, true);
                }
            }
        }
    }

    let elsewhere = unsafe { (*app_ptr).borrow() }.handed_off;
    if elsewhere {
        // A folder of the other kind: its window plays it, this one was never shown.
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    } else if !hidden {
        unsafe {
            if !init_fullscreen {
                let _ = ShowWindow(hwnd, SW_SHOW);
            }
            let _ = SetForegroundWindow(hwnd);
        }
    }

    // Register OLE IDropTarget for drag-and-drop (never WM_DROPFILES). It can wait until the window shows.
    let ole = ole_initialize();
    let drop_ok = register_ole_drop_target(hwnd, app_ptr);
    unsafe { (*app_ptr).borrow_mut() }.ole_drop_registered = drop_ok;

    // Main zero-idle-CPU message and VSync frame loop.
    let mut msg = MSG::default();
    'main_loop: loop {
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            if msg.message == WM_QUIT {
                break 'main_loop;
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            drain_pending_commands(app_ptr);
        }

        drain_pending_commands(app_ptr);

        // At most one paint per screen refresh, however fast the mouse or the engine sends events.
        // The first paint after a quiet time starts at once; at rest nothing runs.
        let (want, ready, wait_handle) = {
            let mut app = unsafe { (*app_ptr).borrow_mut() };
            let want = app.is_visible() && app.ui_host.is_some() && (app.dirty || app.last_paint.animating);
            let ready = want && app.ui_host.as_mut().is_some_and(|h| h.try_take_frame_token());
            (want, ready, app.ui_host.as_ref().and_then(|h| h.frame_wait_handle()))
        };
        if ready {
            unsafe { (*app_ptr).borrow_mut() }.paint_now(true);
            drain_pending_commands(app_ptr);
            continue;
        }
        if want {
            let handles = wait_handle.map(|h| [h]);
            let wait = unsafe { MsgWaitForMultipleObjectsEx(handles.as_ref().map(|h| h.as_slice()), 100, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
            let signaled = wait_handle.is_some() && wait == WAIT_OBJECT_0;
            if signaled || wait == WAIT_TIMEOUT {
                let mut app = unsafe { (*app_ptr).borrow_mut() };
                if let (true, Some(h)) = (signaled, app.ui_host.as_mut()) {
                    h.note_frame_token_signaled();
                }
                app.paint_now(true);
                drop(app);
                drain_pending_commands(app_ptr);
            }
            continue;
        }

        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if ret.0 <= 0 {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        drain_pending_commands(app_ptr);
    }

    // Cleanup: clear userdata before dropping `App`.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = Box::from_raw(app_ptr);
    }
    if ole {
        ole_uninitialize();
    }
    0
}

fn drain_pending_commands(app_ptr: *const RefCell<App>) {
    loop {
        let next_cmd = {
            let mut app = unsafe { (*app_ptr).borrow_mut() };
            app.pending_commands.pop_front()
        };
        let Some(cmd) = next_cmd else {
            break;
        };

        match cmd {
            Command::OpenDialog => {
                let (hwnd, hidden, initial_dir) = {
                    let app = unsafe { (*app_ptr).borrow() };
                    (
                        app.hwnd,
                        app.hidden,
                        app.settings_store.get().last_open_folder.clone(),
                    )
                };
                if !hidden {
                    let media_exts: Vec<&str> = VIDEO_EXTENSIONS
                        .iter()
                        .chain(AUDIO_EXTENSIONS.iter())
                        .copied()
                        .collect();
                    if let Some(chosen) = show_file_open_dialog(
                        hwnd,
                        initial_dir.as_deref(),
                        &[
                            ("Media Files", &media_exts),
                            ("Video Files", VIDEO_EXTENSIONS),
                            ("Music Files", AUDIO_EXTENSIONS),
                        ],
                    ) {
                        let mut app = unsafe { (*app_ptr).borrow_mut() };
                        if is_subtitle_path(&chosen) {
                            app.open_file(chosen);
                        } else {
                            app.open_file_internal(chosen, None, false, false, OpenNav::ManualPick);
                        }
                    }
                }
            }
            Command::ChangeFolder => {
                let (hwnd, hidden, file) = {
                    let app = unsafe { (*app_ptr).borrow() };
                    (app.hwnd, app.hidden, app.current_file.clone())
                };
                if let (false, Some(dir)) = (hidden, file.as_deref().and_then(Path::parent)) {
                    // The folder opens in the user's default file explorer. A double click on any video there comes
                    // back to this window.
                    unsafe {
                        let _ = AllowSetForegroundWindow(ASFW_ANY);
                        let w = to_wide_null(&dir.display().to_string());
                        ShellExecuteW(Some(hwnd), PCWSTR::null(), PCWSTR(w.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
                    }
                }
            }
            Command::AddSubDialog | Command::AddSubDialogIn { .. } => {
                let slot = match cmd {
                    Command::AddSubDialogIn { slot } => slot,
                    _ => SubSlot::Bottom,
                };
                let (hwnd, hidden, initial_dir) = {
                    let app = unsafe { (*app_ptr).borrow() };
                    let dir = app
                        .current_file
                        .as_ref()
                        .and_then(|p| p.parent())
                        .map(|p| p.to_string_lossy().into_owned())
                        .or_else(|| app.settings_store.get().last_open_folder.clone());
                    (app.hwnd, app.hidden, dir)
                };
                if !hidden {
                    if let Some(chosen) = show_file_open_dialog(hwnd, initial_dir.as_deref(), &[("Subtitle Files", SUBTITLE_EXTENSIONS)])
                    {
                        let _ = unsafe { (*app_ptr).borrow_mut() }.add_sub_file_in(slot, chosen);
                    }
                }
            }
            Command::AddAudioDialog => {
                let (hwnd, hidden, dir) = {
                    let app = unsafe { (*app_ptr).borrow() };
                    let dir = app.current_file.as_ref().and_then(|p| p.parent()).map(|p| p.to_string_lossy().into_owned());
                    (app.hwnd, app.hidden, dir)
                };
                if !hidden {
                    if let Some(chosen) = show_file_open_dialog(hwnd, dir.as_deref(), &[("Sound Files", AUDIO_EXTENSIONS)]) {
                        let _ = unsafe { (*app_ptr).borrow_mut() }.add_audio_file(chosen);
                    }
                }
            }
            // Window state changes run with no App borrow, so WM_SIZE / focus messages reach the App.
            Command::WindowMinimize => {
                let hwnd = unsafe { (*app_ptr).borrow() }.hwnd;
                frame_for_animation(hwnd);
                unsafe {
                    let _ = ShowWindow(hwnd, SW_MINIMIZE);
                }
            }
            Command::WindowToggleMaximize => {
                let next = !unsafe { (*app_ptr).borrow() }.state.fullscreen;
                unsafe { (*app_ptr).borrow_mut() }.set_fullscreen(next);
            }
            Command::WindowStartDrag => {
                let (hwnd, hidden, was_fullscreen) = {
                    let app = unsafe { (*app_ptr).borrow() };
                    (app.hwnd, app.hidden, app.state.fullscreen)
                };
                if !hidden {
                    let mut pt = POINT::default();
                    unsafe {
                        let _ = ReleaseCapture();
                        let _ = GetCursorPos(&mut pt);
                    }
                    if was_fullscreen {
                        // Dragging down from the top strip in full screen restores the window cleanly
                        // under the pointer and continues a native move drag, just like Windows Explorer/Chrome.
                        let mon = monitor_full_rect_for_hwnd(hwnd);
                        let work = monitor_work_rect_for_hwnd(hwnd);
                        let ratio = ((pt.x - mon.left) as f32 / (mon.right - mon.left).max(1) as f32)
                            .clamp(0.15, 0.85);
                        let dpi = unsafe { (*app_ptr).borrow() }.dpi();
                        unsafe { (*app_ptr).borrow_mut() }.set_fullscreen(false);
                        let mut wr = RECT::default();
                        if unsafe { GetWindowRect(hwnd, &mut wr) }.is_ok() {
                            let w = (wr.right - wr.left).max(1);
                            let new_x = pt.x - (w as f32 * ratio).round() as i32;
                            let new_y = (pt.y - (18.0 * dpi / 96.0).round() as i32).max(work.top);
                            unsafe {
                                let _ = SetWindowPos(
                                    hwnd,
                                    None,
                                    new_x,
                                    new_y,
                                    0,
                                    0,
                                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                                );
                            }
                            let mut cur = RECT::default();
                            if unsafe { GetWindowRect(hwnd, &mut cur) }.is_ok() {
                                unsafe { (*app_ptr).borrow_mut() }.last_normal_rect = cur;
                            }
                        }
                    }
                    unsafe {
                        let _ = GetCursorPos(&mut pt);
                        let lp = ((pt.x as u16 as u32) | ((pt.y as u16 as u32) << 16)) as isize;
                        SendMessageW(
                            hwnd,
                            WM_NCLBUTTONDOWN,
                            Some(WPARAM(HTCAPTION as usize)),
                            Some(LPARAM(lp)),
                        );
                    }
                }
            }
            other => {
                unsafe { (*app_ptr).borrow_mut() }.execute_command_inner(other);
            }
        }
    }
}

unsafe extern "system" fn main_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<App>;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    match msg {
        WM_NCCALCSIZE => {
            if wparam.0 != 0 {
                // Fullscreen drops WS_CAPTION. Read the style, not the App (borrowed while set_fullscreen runs).
                let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
                if style & WS_CAPTION.0 == WS_CAPTION.0 || style & WS_MAXIMIZE.0 != 0 {
                    let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                    if style & WS_MAXIMIZE.0 != 0 {
                        // rgrc[0] is the NEW window rect: take its monitor, not the old position's.
                        let hmon = MonitorFromRect(&params.rgrc[0], MONITOR_DEFAULTTONEAREST);
                        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
                        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                            params.rgrc[0] = mi.rcMonitor;
                        }
                    }
                    return LRESULT(0);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_WINDOWPOSCHANGING => {
            // Maximized covers the whole monitor, taskbar included (Windows itself offers only the work area).
            let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            let pos = &mut *(lparam.0 as *mut WINDOWPOS);
            if style & WS_MAXIMIZE.0 != 0 && style & WS_MINIMIZE.0 == 0 && !pos.flags.contains(SWP_NOSIZE) {
                let r = RECT { left: pos.x, top: pos.y, right: pos.x + pos.cx, bottom: pos.y + pos.cy };
                let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
                if GetMonitorInfoW(MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
                    let m = mi.rcMonitor;
                    (pos.x, pos.y, pos.cx, pos.cy) = (m.left, m.top, m.right - m.left, m.bottom - m.top);
                    pos.flags &= !SWP_NOMOVE;
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_GETMINMAXINFO => {
            let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
            let dpi = {
                let d = GetDpiForWindow(hwnd);
                if d == 0 { 96.0 } else { d as f32 }
            };
            mmi.ptMinTrackSize.x = (MIN_WIDTH_DIP * dpi / 96.0).round() as i32;
            mmi.ptMinTrackSize.y = (MIN_HEIGHT_DIP * dpi / 96.0).round() as i32;
            LRESULT(0)
        }

        WM_NCHITTEST => {
            let sx = (lparam.0 & 0xFFFF) as i16 as i32;
            let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;

            let Ok(app) = (*ptr).try_borrow() else {
                return LRESULT(HTCLIENT as isize);
            };

            if !app.state.fullscreen && !IsZoomed(hwnd).as_bool() {
                let mut rc = RECT::default();
                if GetWindowRect(hwnd, &mut rc).is_ok() {
                    let dpi = app.dpi() as u32;
                    let bx = (GetSystemMetricsForDpi(SM_CXFRAME, dpi)
                        + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi))
                    .max(6);
                    let by = (GetSystemMetricsForDpi(SM_CYFRAME, dpi)
                        + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi))
                    .max(6);

                    let left = sx < rc.left + bx;
                    let right = sx >= rc.right - bx;
                    let top = sy < rc.top + by;
                    let bottom = sy >= rc.bottom - by;

                    let edge = match (left, right, top, bottom) {
                        (true, _, true, _) => Some(HTTOPLEFT),
                        (_, true, true, _) => Some(HTTOPRIGHT),
                        (true, _, _, true) => Some(HTBOTTOMLEFT),
                        (_, true, _, true) => Some(HTBOTTOMRIGHT),
                        (true, _, _, _) => Some(HTLEFT),
                        (_, true, _, _) => Some(HTRIGHT),
                        (_, _, true, _) => Some(HTTOP),
                        (_, _, _, true) => Some(HTBOTTOM),
                        _ => None,
                    };
                    if let Some(hit) = edge {
                        return LRESULT(hit as isize);
                    }
                }
            }

            let mut pt = POINT { x: sx, y: sy };
            let _ = ScreenToClient(hwnd, &mut pt);
            let x_dip = app.px_to_dip(pt.x);
            let y_dip = app.px_to_dip(pt.y);

            let ht = match app.ui.hit_test(x_dip, y_dip, &app.state) {
                HitZone::Caption => {
                    if app.state.fullscreen {
                        HTCLIENT
                    } else {
                        HTCAPTION
                    }
                }
                HitZone::Minimize => HTMINBUTTON,
                HitZone::Maximize => HTMAXBUTTON,
                HitZone::Close => HTCLOSE,
                HitZone::Client => HTCLIENT,
            };
            LRESULT(ht as isize)
        }

        WM_NCMOUSEMOVE => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                if !app.mouse_tracking_nc {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE | TME_NONCLIENT,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    if TrackMouseEvent(&mut tme).is_ok() {
                        app.mouse_tracking_nc = true;
                    }
                }
                let mut pt = POINT {
                    x: (lparam.0 & 0xFFFF) as i16 as i32,
                    y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
                };
                let _ = ScreenToClient(hwnd, &mut pt);
                let x = app.px_to_dip(pt.x);
                let y = app.px_to_dip(pt.y);
                app.dispatch_ui_event(UiEvent::MouseMove { x, y });
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_NCMOUSELEAVE => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                app.mouse_tracking_nc = false;
                app.pressed_nc_button = None;
                if !app.mouse_tracking_client {
                    app.dispatch_ui_event(UiEvent::MouseLeave);
                }
            }
            LRESULT(0)
        }

        WM_NCLBUTTONDOWN => {
            let ht = wparam.0 as u32;
            if matches!(ht, HTMINBUTTON | HTMAXBUTTON | HTCLOSE) {
                if let Ok(mut app) = (*ptr).try_borrow_mut() {
                    app.pressed_nc_button = Some(ht);
                    let mut pt = POINT {
                        x: (lparam.0 & 0xFFFF) as i16 as i32,
                        y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
                    };
                    let _ = ScreenToClient(hwnd, &mut pt);
                    let x = app.px_to_dip(pt.x);
                    let y = app.px_to_dip(pt.y);
                    app.dispatch_ui_event(UiEvent::MouseMove { x, y });
                }
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_SYSCOMMAND => {
            let sc = (wparam.0 & 0xFFF0) as u32;
            if sc == SC_MAXIMIZE {
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                if let Ok(mut app) = (*ptr).try_borrow_mut() {
                    app.pending_commands
                        .push_back(Command::SetFullscreen { fullscreen: true });
                    let _ = PostMessageW(Some(hwnd), WM_APP_RUN_COMMANDS, WPARAM(0), LPARAM(0));
                }
                return LRESULT(0);
            }
            if sc == SC_MINIMIZE {
                frame_for_animation(hwnd);
            }
            if sc == SC_RESTORE && !IsIconic(hwnd).as_bool() {
                if let Ok(mut app) = (*ptr).try_borrow_mut() {
                    if app.state.fullscreen {
                        app.pending_commands
                            .push_back(Command::SetFullscreen { fullscreen: false });
                        let _ = PostMessageW(Some(hwnd), WM_APP_RUN_COMMANDS, WPARAM(0), LPARAM(0));
                        return LRESULT(0);
                    }
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_NCLBUTTONDBLCLK => {
            if wparam.0 as u32 == HTCAPTION {
                if let Ok(mut app) = (*ptr).try_borrow_mut() {
                    app.pending_commands.push_back(Command::WindowToggleMaximize);
                    let _ = PostMessageW(Some(hwnd), WM_APP_RUN_COMMANDS, WPARAM(0), LPARAM(0));
                }
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_NCLBUTTONUP => {
            let ht = wparam.0 as u32;
            if matches!(ht, HTMINBUTTON | HTMAXBUTTON | HTCLOSE) {
                if let Ok(mut app) = (*ptr).try_borrow_mut() {
                    let matched = app.pressed_nc_button.take() == Some(ht);
                    if matched {
                        let cmd = match ht {
                            HTMINBUTTON => Command::WindowMinimize,
                            HTMAXBUTTON => Command::WindowToggleMaximize,
                            HTCLOSE => Command::WindowClose,
                            _ => unreachable!(),
                        };
                        app.pending_commands.push_back(cmd);
                        let _ = PostMessageW(Some(hwnd), WM_APP_RUN_COMMANDS, WPARAM(0), LPARAM(0));
                    }
                }
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_SETCURSOR => {
            let hit = (lparam.0 & 0xFFFF) as u32;
            if hit == HTCLIENT {
                if let Ok(app) = (*ptr).try_borrow() {
                    if app.last_paint.hide_cursor {
                        SetCursor(None);
                    } else {
                        SetCursor(Some(app.arrow_cursor));
                    }
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_ERASEBKGND => LRESULT(1),

        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !hdc.is_invalid() {
                let brush = HBRUSH(GetStockObject(BLACK_BRUSH).0);
                FillRect(hdc, &ps.rcPaint, brush);
            }
            let _ = EndPaint(hwnd, &ps);
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                if !app.in_sizemove {
                    app.mark_dirty();
                }
            }
            LRESULT(0)
        }

        WM_SIZE => {
            let size_type = wparam.0 as u32;
            let w = (lparam.0 & 0xFFFF) as u32;
            let h = ((lparam.0 >> 16) & 0xFFFF) as u32;
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                if !app.hidden {
                    app.follow_window_state();
                } else if size_type == SIZE_MAXIMIZED && !app.state.fullscreen {
                    app.pending_commands
                        .push_back(Command::SetFullscreen { fullscreen: true });
                    let _ = PostMessageW(Some(hwnd), WM_APP_RUN_COMMANDS, WPARAM(0), LPARAM(0));
                } else if size_type == SIZE_RESTORED && app.state.fullscreen {
                    // Restored from minimized while in full screen: keep full monitor coverage.
                    let mon = monitor_full_rect_for_hwnd(hwnd);
                    let mut cur = RECT::default();
                    if GetWindowRect(hwnd, &mut cur).is_ok()
                        && (cur.left != mon.left
                            || cur.top != mon.top
                            || cur.right != mon.right
                            || cur.bottom != mon.bottom)
                    {
                        let swp = SWP_FRAMECHANGED
                            | SWP_NOOWNERZORDER
                            | if app.hidden {
                                SWP_NOACTIVATE
                            } else {
                                SET_WINDOW_POS_FLAGS(0)
                            };
                        let _ = SetWindowPos(
                            hwnd,
                            Some(HWND_TOP),
                            mon.left,
                            mon.top,
                            mon.right - mon.left,
                            mon.bottom - mon.top,
                            swp,
                        );
                    }
                }
                if app.in_sizemove {
                    app.queue_live_resize(w, h);
                } else {
                    app.on_resize(w, h);
                }
                app.sync_iconic_thumbnail_mode();
            } else {
                let _ = PostMessageW(Some(hwnd), WM_APP_RESYNC, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }

        WM_MOVE => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                if !app.state.fullscreen && !IsZoomed(hwnd).as_bool() && !IsIconic(hwnd).as_bool() {
                    let mut rc = RECT::default();
                    if GetWindowRect(hwnd, &mut rc).is_ok() {
                        app.last_normal_rect = rc;
                    }
                }
            } else {
                let _ = PostMessageW(Some(hwnd), WM_APP_RESYNC, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }

        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as f32;
            let suggested = &*(lparam.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                None,
                suggested.left,
                suggested.top,
                suggested.right - suggested.left,
                suggested.bottom - suggested.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                if let Some(ref mut host) = app.ui_host {
                    let _ = host.set_dpi(new_dpi);
                }
                app.mark_dirty();
            } else {
                let _ = PostMessageW(Some(hwnd), WM_APP_RESYNC, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }

        WM_APP_RESYNC => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                app.follow_window_state();
                let dpi = GetDpiForWindow(hwnd);
                if dpi != 0 {
                    if let Some(ref mut host) = app.ui_host {
                        let _ = host.set_dpi(dpi as f32);
                    }
                }
                let mut rc = RECT::default();
                if GetClientRect(hwnd, &mut rc).is_ok() {
                    app.on_resize((rc.right - rc.left).max(0) as u32, (rc.bottom - rc.top).max(0) as u32);
                }
                app.sync_iconic_thumbnail_mode();
                app.mark_dirty();
            } else {
                let _ = PostMessageW(Some(hwnd), WM_APP_RESYNC, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }

        WM_MOUSEMOVE => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                if !app.mouse_tracking_client {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    if TrackMouseEvent(&mut tme).is_ok() {
                        app.mouse_tracking_client = true;
                    }
                }
                let x = app.px_to_dip((lparam.0 & 0xFFFF) as i16 as i32);
                let y = app.px_to_dip(((lparam.0 >> 16) & 0xFFFF) as i16 as i32);
                app.dispatch_ui_event(UiEvent::MouseMove { x, y });
            }
            LRESULT(0)
        }

        WM_MOUSELEAVE => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                app.mouse_tracking_client = false;
                if !app.mouse_tracking_nc {
                    app.dispatch_ui_event(UiEvent::MouseLeave);
                }
            }
            LRESULT(0)
        }

        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            let button = match msg {
                WM_LBUTTONDOWN => MouseButton::Left,
                WM_RBUTTONDOWN => MouseButton::Right,
                _ => MouseButton::Middle,
            };
            SetCapture(hwnd);
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                let x = app.px_to_dip((lparam.0 & 0xFFFF) as i16 as i32);
                let y = app.px_to_dip(((lparam.0 >> 16) & 0xFFFF) as i16 as i32);
                let mods = current_modifiers();
                app.dispatch_ui_event(UiEvent::MouseDown { x, y, button, mods });
            }
            LRESULT(0)
        }

        WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP => {
            let button = match msg {
                WM_LBUTTONUP => MouseButton::Left,
                WM_RBUTTONUP => MouseButton::Right,
                _ => MouseButton::Middle,
            };
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                let x = app.px_to_dip((lparam.0 & 0xFFFF) as i16 as i32);
                let y = app.px_to_dip(((lparam.0 >> 16) & 0xFFFF) as i16 as i32);
                let mods = current_modifiers();
                app.dispatch_ui_event(UiEvent::MouseUp { x, y, button, mods });
            }
            // Only release mouse capture when no mouse button remains held (MK_LBUTTON|MK_RBUTTON|MK_MBUTTON = 0x13),
            // and AFTER MouseUp so synchronous WM_CAPTURECHANGED cannot cancel the click activation.
            if (wparam.0 & 0x13) == 0 {
                let _ = ReleaseCapture();
            }
            LRESULT(0)
        }

        WM_LBUTTONDBLCLK | WM_RBUTTONDBLCLK | WM_MBUTTONDBLCLK => {
            let button = match msg {
                WM_LBUTTONDBLCLK => MouseButton::Left,
                WM_RBUTTONDBLCLK => MouseButton::Right,
                _ => MouseButton::Middle,
            };
            SetCapture(hwnd);
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                let x = app.px_to_dip((lparam.0 & 0xFFFF) as i16 as i32);
                let y = app.px_to_dip(((lparam.0 >> 16) & 0xFFFF) as i16 as i32);
                app.dispatch_ui_event(UiEvent::DoubleClick { x, y, button });
            }
            LRESULT(0)
        }

        WM_CANCELMODE | WM_CAPTURECHANGED => {
            if msg == WM_CANCELMODE {
                let _ = ReleaseCapture();
            }
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                app.pressed_nc_button = None;
                app.dispatch_ui_event(UiEvent::FocusChanged { focused: false });
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_INPUT => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                let now = app.clock.now_secs();
                if let Some(ratio) = app.touchpad.input(lparam, now) {
                    app.dispatch_ui_event(UiEvent::Pinch { ratio });
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_MOUSEWHEEL => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                let raw_delta = ((wparam.0 >> 16) as i16) as f32;
                let delta = raw_delta / 120.0;
                let mut pt = POINT {
                    x: (lparam.0 & 0xFFFF) as i16 as i32,
                    y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
                };
                let _ = ScreenToClient(hwnd, &mut pt);
                let x = app.px_to_dip(pt.x);
                let y = app.px_to_dip(pt.y);
                let mut mods = current_modifiers();
                // Windows Precision Touchpad two-finger pinch-to-zoom sets MK_CONTROL (0x0008) in wparam
                // without depressing the physical Ctrl key.
                if (wparam.0 & 0x0008) != 0 {
                    let now = app.clock.now_secs();
                    // The fingers themselves tell more than these notches (WM_INPUT below).
                    if !mods.ctrl && app.touchpad.begin(now) {
                        return LRESULT(0);
                    }
                    mods.ctrl = true;
                }
                if (wparam.0 & 0x0004) != 0 {
                    mods.shift = true;
                }
                app.dispatch_ui_event(UiEvent::Wheel { x, y, delta, mods });
            }
            LRESULT(0)
        }

        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = wparam.0 as u16;
            if msg == WM_SYSKEYDOWN && (vk == VK_F4.0 || vk == VK_SPACE.0) {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            // Browser, volume, media and launch keys (VK_BROWSER_BACK..VK_LAUNCH_APP2): DefWindowProc turns them
            // into WM_APPCOMMAND; system volume keys need that.
            if (0xA6..=0xB7).contains(&vk) {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            let mut scan = ((lparam.0 >> 16) & 0xFF) as u16;
            if (lparam.0 >> 24) & 1 != 0 {
                scan |= 0xE000; // extended key: the keymap must not read it as a letter key
            }
            let repeat = (lparam.0 & (1 << 30)) != 0;
            let mods = current_modifiers();
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                app.dispatch_ui_event(UiEvent::Key {
                    vk,
                    scan,
                    mods,
                    repeat,
                });
            }
            LRESULT(0)
        }

        WM_APPCOMMAND => {
            let cmd_id = ((lparam.0 as usize >> 16) & 0x0FFF) as u16;
            if matches!(cmd_id, APPCMD_BROWSER_BACKWARD | APPCMD_BROWSER_FORWARD) {
                if let Ok(mut app) = (*ptr).try_borrow_mut() {
                    app.dispatch_ui_event(UiEvent::SideButton { forward: cmd_id == APPCMD_BROWSER_FORWARD });
                }
                return LRESULT(1);
            }
            let mapped = match cmd_id {
                APPCMD_MEDIA_PLAY_PAUSE => Some(Command::TogglePause),
                APPCMD_MEDIA_PLAY => Some(Command::SetPaused { paused: false }),
                APPCMD_MEDIA_PAUSE => Some(Command::SetPaused { paused: true }),
                APPCMD_MEDIA_NEXTTRACK => Some(Command::Next),
                APPCMD_MEDIA_PREVIOUSTRACK => Some(Command::Prev),
                APPCMD_MEDIA_STOP => Some(Command::CloseVideo),
                _ => None,
            };
            if let Some(cmd) = mapped {
                let smtc_active = (*ptr)
                    .try_borrow()
                    .map(|a| a.smtc.is_active())
                    .unwrap_or(false);
                if smtc_active {
                    // SMTC owns media keys while active; let DefWindowProc forward to Shell/SMTC
                    // so one key press never acts twice.
                    return DefWindowProcW(hwnd, msg, wparam, lparam);
                }
                if let Ok(mut app) = (*ptr).try_borrow_mut() {
                    app.pending_commands.push_back(cmd);
                    let _ = PostMessageW(Some(hwnd), WM_APP_RUN_COMMANDS, WPARAM(0), LPARAM(0));
                }
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_ACTIVATE => {
            let active = (wparam.0 & 0xFFFF) != 0;
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                if app.window_focused != active {
                    app.window_focused = active;
                    app.dispatch_ui_event(UiEvent::FocusChanged { focused: active });
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_SETFOCUS => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                if !app.window_focused {
                    app.window_focused = true;
                    app.dispatch_ui_event(UiEvent::FocusChanged { focused: true });
                }
            }
            LRESULT(0)
        }

        WM_KILLFOCUS => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                if app.window_focused {
                    app.window_focused = false;
                    app.dispatch_ui_event(UiEvent::FocusChanged { focused: false });
                }
            }
            LRESULT(0)
        }

        WM_SETTINGCHANGE => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                app.handle_setting_change(lparam);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_TIMER => {
            if wparam.0 == TIMER_UI_WAKE {
                let _ = KillTimer(Some(hwnd), TIMER_UI_WAKE);
                if let Ok(mut app) = (*ptr).try_borrow_mut() {
                    app.wake_timer_target = None;
                    app.dispatch_ui_event(UiEvent::Tick);
                } else {
                    let _ = SetTimer(Some(hwnd), TIMER_UI_WAKE, 1, None); // App busy: tick again soon
                }
                return LRESULT(0);
            }
            if wparam.0 == TIMER_SETTLE {
                let _ = KillTimer(Some(hwnd), TIMER_SETTLE);
                if let Ok(app) = (*ptr).try_borrow() {
                    app.settle_fullscreen();
                }
                return LRESULT(0);
            }
            if wparam.0 == TIMER_SETTINGS_SAVE {
                if let Ok(mut app) = (*ptr).try_borrow_mut() {
                    app.flush_settings();
                }
                return LRESULT(0);
            }
            if wparam.0 == TIMER_VOLUME_SAVE {
                if let Ok(mut app) = (*ptr).try_borrow_mut() {
                    app.flush_volumes();
                }
                return LRESULT(0);
            }
            if wparam.0 == TIMER_ICONIC_THUMB {
                if let Ok(mut app) = (*ptr).try_borrow_mut() {
                    app.sync_iconic_thumbnail_schedule();
                }
                return LRESULT(0);
            }
            if wparam.0 == TIMER_MODAL_FRAME {
                if let Ok(mut app) = (*ptr).try_borrow_mut() {
                    if app.pending_resize.is_some() {
                        if app.can_step_live_resize() {
                            app.flush_live_resize(false);
                        }
                    } else if (app.dirty || app.last_paint.animating) && app.can_step_live_resize() {
                        app.paint_now(false);
                    }
                }
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_ENTERSIZEMOVE | WM_ENTERMENULOOP => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                if msg == WM_ENTERSIZEMOVE {
                    app.in_sizemove = true;
                    app.pending_resize = None;
                }
                app.modal_depth += 1;
                if app.modal_depth == 1 {
                    // 8 ms tick gated by DXGI frame-latency token tracks 60-144 Hz smoothly without stalling ResizeBuffers.
                    let _ = SetTimer(Some(hwnd), TIMER_MODAL_FRAME, 8, None);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_EXITSIZEMOVE | WM_EXITMENULOOP => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                if msg == WM_EXITSIZEMOVE {
                    app.in_sizemove = false;
                    app.flush_live_resize(true);
                }
                app.modal_depth = app.modal_depth.saturating_sub(1);
                if app.modal_depth == 0 {
                    let _ = KillTimer(Some(hwnd), TIMER_MODAL_FRAME);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_COPYDATA => {
            if lparam.0 != 0 {
                let cds = &*(lparam.0 as *const COPYDATASTRUCT);
                if cds.dwData == COPYDATA_OFFER_SOUND && !cds.lpData.is_null() {
                    let bytes = std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize);
                    let path = PathBuf::from(String::from_utf8_lossy(bytes).into_owned());
                    if let Ok(mut app) = (*ptr).try_borrow_mut() {
                        if app.is_sound_of_open_film(&path) {
                            app.pending_commands.push_back(Command::AddAudioFile { path });
                            let _ = PostMessageW(Some(hwnd), WM_APP_RUN_COMMANDS, WPARAM(0), LPARAM(0));
                            return LRESULT(1);
                        }
                    }
                    return LRESULT(0);
                }
                if cds.dwData == COPYDATA_OPEN_PATH && !cds.lpData.is_null() && cds.cbData > 0 {
                    let slice = std::slice::from_raw_parts(
                        cds.lpData as *const u8,
                        cds.cbData as usize,
                    );
                    if let Ok(path_str) = std::str::from_utf8(slice) {
                        let trimmed = path_str.trim();
                        if !trimmed.is_empty() {
                            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                                app.pending_commands.push_back(Command::OpenFile {
                                    path: PathBuf::from(trimmed),
                                });
                                let _ = PostMessageW(
                                    Some(hwnd),
                                    WM_APP_RUN_COMMANDS,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                        }
                    }
                    if IsIconic(hwnd).as_bool() {
                        let _ = ShowWindow(hwnd, SW_RESTORE);
                    }
                    let _ = SetForegroundWindow(hwnd);
                    return LRESULT(1);
                }
            }
            LRESULT(0)
        }

        WM_APP_MPV_WAKEUP => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                app.poll_engine();
            } else {
                // App is busy (re-entered from a command): try again, or the wakeup is lost for good.
                let _ = PostMessageW(Some(hwnd), WM_APP_MPV_WAKEUP, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }

        WM_APP_SCAN_READY => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                app.handle_scan_ready();
            } else {
                // App is busy (re-entered from a command): try again, or the wakeup is lost for good.
                let _ = PostMessageW(Some(hwnd), WM_APP_SCAN_READY, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }

        WM_APP_PIPE_REQ => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                app.handle_pipe_requests();
            } else {
                // App is busy (re-entered from a command): try again, or the wakeup is lost for good.
                let _ = PostMessageW(Some(hwnd), WM_APP_PIPE_REQ, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }

        WM_APP_SUBS_EVENT => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                app.handle_subs_events();
            } else {
                let _ = PostMessageW(Some(hwnd), WM_APP_SUBS_EVENT, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }

        WM_APP_UPDATE_EVENT => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                app.handle_update_events();
            } else {
                let _ = PostMessageW(Some(hwnd), WM_APP_UPDATE_EVENT, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }

        WM_APP_MUSIC_EVENT => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                app.handle_music_events();
            } else {
                let _ = PostMessageW(Some(hwnd), WM_APP_MUSIC_EVENT, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }

        WM_APP_SMTC_EVENT => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                app.handle_smtc_events();
            } else {
                let _ = PostMessageW(Some(hwnd), WM_APP_SMTC_EVENT, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }

        WM_APP_RUN_COMMANDS => LRESULT(0),

        WM_APP_SETTINGS => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                app.take_shared_settings();
            } else {
                let _ = PostMessageW(Some(hwnd), WM_APP_SETTINGS, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }

        WM_APP_TASKBAR_WHEEL => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                if app.state.has_media() {
                    let notches = wparam.0 as isize as f64;
                    let base = if app.state.muted { 0.0 } else { app.state.volume };
                    let volume = clamp_volume(base + 5.0 * notches);
                    let muted = app.state.muted;
                    let now_muted = muted && volume <= 0.0;
                    let dir = if notches > 0.0 {
                        1
                    } else if notches < 0.0 {
                        -1
                    } else {
                        0
                    };
                    app.dispatch_ui_event(UiEvent::TaskbarVolume {
                        volume,
                        muted: now_muted,
                        dir,
                    });
                    app.pending_commands.push_back(Command::SetVolume { volume });
                    if muted && volume > 0.0 {
                        app.pending_commands.push_back(Command::SetMuted { muted: false });
                    }
                    let _ = app.sync_iconic_thumbnail_schedule();
                }
            }
            LRESULT(0)
        }

        WM_DWMSENDICONICTHUMBNAIL => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                app.send_iconic_thumbnail(lparam.0);
            } else {
                let _ = PostMessageW(Some(hwnd), WM_APP_INVALIDATE_THUMB, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }

        WM_DWMSENDICONICLIVEPREVIEWBITMAP => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                app.send_iconic_live_preview();
            } else {
                let _ = PostMessageW(Some(hwnd), WM_APP_INVALIDATE_THUMB, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }

        WM_APP_INVALIDATE_THUMB => {
            if let Ok(app) = (*ptr).try_borrow() {
                if app.iconic_bitmap {
                    invalidate_iconic_bitmaps(hwnd);
                }
            }
            LRESULT(0)
        }

        WM_COMMAND if (wparam.0 >> 16) as u32 == THBN_CLICKED => {
            let cmd = match (wparam.0 & 0xFFFF) as u32 {
                taskbar::BTN_PREV => Command::Prev,
                taskbar::BTN_NEXT => Command::Next,
                _ => Command::TogglePause,
            };
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                app.pending_commands.push_back(cmd);
                // It can come as a sent message: wake the loop that runs the commands.
                let _ = PostMessageW(Some(hwnd), WM_APP_RUN_COMMANDS, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }

        // Handled on the press; the release must not become a browser command as well.
        WM_XBUTTONDOWN | WM_XBUTTONDBLCLK => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                app.dispatch_ui_event(UiEvent::SideButton { forward: (wparam.0 >> 16) & 0xFFFF == 2 });
            }
            LRESULT(1)
        }
        WM_XBUTTONUP => LRESULT(1),

        WM_QUERYENDSESSION => LRESULT(1),

        WM_ENDSESSION => {
            // Shutdown or sign-out: keep the resume point, window bounds and settings.
            if wparam.0 != 0 {
                if let Ok(mut app) = (*ptr).try_borrow_mut() {
                    app.save_current_resume(true);
                    app.save_window_bounds();
                    app.flush_settings();
                    app.flush_volumes();
                }
                finish_disk_writes();
            }
            LRESULT(0)
        }

        WM_CLOSE => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                app.subs.cancel_all();
                app.flush_settings();
                app.flush_volumes();
                app.save_current_resume(true);
                app.save_window_bounds();
                app.maybe_launch_ready_update_on_close();
                app.update.shutdown();
                app.music_svc.shutdown();
                app.smtc.shutdown();
                if let Some(ref pipe) = app.pipe {
                    pipe.stop();
                }
                if app.sleep_inhibit != SleepInhibit::Off {
                    SetThreadExecutionState(ES_CONTINUOUS);
                    app.sleep_inhibit = SleepInhibit::Off;
                }
            }
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }

        WM_DESTROY => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                if app.ole_drop_registered {
                    revoke_ole_drop_target(hwnd);
                    app.ole_drop_registered = false;
                }
                // Tear down engine & UI host while the HWND is still valid.
                app.engine = None;
                app.ui_host = None;
            }
            PostQuitMessage(0);
            LRESULT(0)
        }

        _ if msg == taskbar::button_created_msg() => {
            if let Ok(mut app) = (*ptr).try_borrow_mut() {
                if !app.hidden {
                    app.taskbar.button_created(hwnd);
                }
            }
            LRESULT(0)
        }

        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn video_child_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !hdc.is_invalid() {
                let brush = HBRUSH(GetStockObject(BLACK_BRUSH).0);
                FillRect(hdc, &ps.rcPaint, brush);
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn register_window_classes(hinstance: HINSTANCE, cursor: HCURSOR, brush: HBRUSH) {
    let main_w = to_wide_null(MAIN_WINDOW_CLASS);
    let main_wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_DBLCLKS,
        lpfnWndProc: Some(main_wnd_proc),
        hInstance: hinstance,
        hCursor: cursor,
        hIcon: unsafe { windows::Win32::UI::WindowsAndMessaging::LoadIconW(Some(hinstance), PCWSTR(1 as _)).unwrap_or_default() },
        hbrBackground: brush,
        lpszClassName: PCWSTR(main_w.as_ptr()),
        ..Default::default()
    };
    unsafe {
        RegisterClassExW(&main_wc);
    }

    let vid_w = to_wide_null(VIDEO_WINDOW_CLASS);
    let vid_wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: WNDCLASS_STYLES(0),
        lpfnWndProc: Some(video_child_wnd_proc),
        hInstance: hinstance,
        hCursor: cursor,
        hbrBackground: brush,
        lpszClassName: PCWSTR(vid_w.as_ptr()),
        ..Default::default()
    };
    unsafe {
        RegisterClassExW(&vid_wc);
    }
}

fn current_modifiers() -> Modifiers {
    unsafe {
        Modifiers {
            ctrl: GetKeyState(VK_CONTROL.0 as i32) < 0,
            shift: GetKeyState(VK_SHIFT.0 as i32) < 0,
            alt: GetKeyState(VK_MENU.0 as i32) < 0,
        }
    }
}

fn read_reduced_motion() -> bool {
    let mut enabled: i32 = 1;
    let res = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled as *mut i32).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    res.is_ok() && enabled == 0
}

fn monitor_work_rect_for_hwnd(hwnd: HWND) -> RECT {
    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(hmon, &mut mi).as_bool() } {
        mi.rcWork
    } else {
        RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        }
    }
}

fn monitor_full_rect_for_hwnd(hwnd: HWND) -> RECT {
    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(hmon, &mut mi).as_bool() } {
        mi.rcMonitor
    } else {
        RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        }
    }
}

fn is_window_snapped(hwnd: HWND) -> bool {
    let mut win_rc = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut win_rc) }.is_err() {
        return false;
    }
    let work = monitor_work_rect_for_hwnd(hwnd);
    let win_h = win_rc.bottom - win_rc.top;
    let work_h = work.bottom - work.top;

    // Half-screen vertical snap fills the monitor work height.
    if work_h > 0 && win_h >= work_h - 16 {
        return true;
    }

    // Aero Snap / Snap Layouts keep pre-snap dimensions in GetWindowPlacement.rcNormalPosition.
    let mut wp = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    if unsafe { GetWindowPlacement(hwnd, &mut wp) }.is_ok() {
        let nr = wp.rcNormalPosition;
        let nw = nr.right - nr.left;
        let nh = nr.bottom - nr.top;
        let cw = win_rc.right - win_rc.left;
        if (nw - cw).abs() > 24 || (nh - win_h).abs() > 24 {
            return true;
        }
    }
    false
}

fn compute_initial_window_rect(saved: Option<WindowBounds>, music: bool) -> (RECT, bool) {
    let primary_origin = RECT {
        left: 0,
        top: 0,
        right: 1,
        bottom: 1,
    };
    let primary_mon = unsafe { MonitorFromRect(&primary_origin, MONITOR_DEFAULTTONEAREST) };
    let mut primary_mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let primary_work = if unsafe { GetMonitorInfoW(primary_mon, &mut primary_mi).as_bool() } {
        primary_mi.rcWork
    } else {
        RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        }
    };

    if let Some(wb) = saved {
        let rc = RECT {
            left: wb.x,
            top: wb.y,
            right: wb.x + wb.width as i32,
            bottom: wb.y + wb.height as i32,
        };
        let mon = unsafe { MonitorFromRect(&rc, MONITOR_DEFAULTTONULL) };
        if !mon.is_invalid() {
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if unsafe { GetMonitorInfoW(mon, &mut mi).as_bool() } {
                let clamped = clamp_rect_to_work(rc, mi.rcWork);
                return (clamped, wb.maximized);
            }
        }
        let clamped = clamp_rect_to_work(rc, primary_work);
        return (clamped, wb.maximized);
    }

    // First run: 960x540 (music: smaller and upright) centered on primary monitor work area.
    // DIPs -> pixels of the primary monitor (the process is per-monitor DPI aware here).
    let scale = unsafe { windows::Win32::UI::HiDpi::GetDpiForSystem() } as f32 / 96.0;
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let (w, h) = if music { MUSIC_SIZE_DIP } else { (DEFAULT_WIDTH_DIP, DEFAULT_HEIGHT_DIP) };
    let w = ((w * scale) as i32).min(primary_work.right - primary_work.left);
    let h = ((h * scale) as i32).min(primary_work.bottom - primary_work.top);
    let x = primary_work.left + (primary_work.right - primary_work.left - w) / 2;
    let y = primary_work.top + (primary_work.bottom - primary_work.top - h) / 2;
    (
        RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        },
        false,
    )
}

fn clamp_rect_to_work(rc: RECT, work: RECT) -> RECT {
    let work_w = (work.right - work.left).max(MIN_WIDTH_DIP as i32);
    let work_h = (work.bottom - work.top).max(MIN_HEIGHT_DIP as i32);
    let w = (rc.right - rc.left).clamp(MIN_WIDTH_DIP as i32, work_w);
    let h = (rc.bottom - rc.top).clamp(MIN_HEIGHT_DIP as i32, work_h);
    let x = rc.left.clamp(work.left, (work.right - w).max(work.left));
    let y = rc.top.clamp(work.top, (work.bottom - h).max(work.top));
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

fn set_dwm_dark_mode(hwnd: HWND, dark: bool) {
    let val: i32 = if dark { 1 } else { 0 };
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&val as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        );
    }
}

fn set_dwm_iconic_bitmap(hwnd: HWND, enabled: bool) {
    let val: i32 = if enabled { 1 } else { 0 };
    let size = std::mem::size_of::<i32>() as u32;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_FORCE_ICONIC_REPRESENTATION,
            (&val as *const i32).cast(),
            size,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_HAS_ICONIC_BITMAP,
            (&val as *const i32).cast(),
            size,
        );
    }
}

fn invalidate_iconic_bitmaps(hwnd: HWND) {
    unsafe {
        let _ = DwmInvalidateIconicBitmaps(hwnd);
    }
}

/// Tell the taskbar that this window is full screen (or no longer is).
fn mark_fullscreen_window(hwnd: HWND, full: bool) {
    unsafe {
        if let Ok(t) = CoCreateInstance::<_, ITaskbarList2>(&TaskbarList, None, CLSCTX_INPROC_SERVER) {
            if t.HrInit().is_ok() {
                let _ = t.MarkFullscreenWindow(hwnd, full);
            }
        }
    }
}

/// Give a full-screen window its frame styles back, so that Windows animates the minimize that follows.
fn frame_for_animation(hwnd: HWND) {
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_STYLE);
        if style as u32 & WS_MAXIMIZE.0 != 0 {
            SetWindowLongW(hwnd, GWL_STYLE, style | (WS_CAPTION.0 | WS_THICKFRAME.0) as i32);
        }
    }
}

fn set_dwm_rounded_corners(hwnd: HWND, rounded: bool) {
    // DWMWA_WINDOW_CORNER_PREFERENCE = 33; DWMWCP_ROUND = 2, DWMWCP_DONOTROUND = 1.
    let pref: u32 = if rounded { 2 } else { 1 };
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(33),
            (&pref as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
    }
}

#[repr(C)]
struct DwmMargins {
    cx_left_width: i32,
    cx_right_width: i32,
    cy_top_height: i32,
    cy_bottom_height: i32,
}

fn extend_dwm_frame_shadow(hwnd: HWND) {
    // Dynamic lookup avoids extra Cargo.toml Win32_UI_Controls feature while enabling
    // native DWM drop shadow & Win11 rounded border on our frameless WM_NCCALCSIZE window.
    let dll = to_wide_null("dwmapi.dll");
    let Ok(hmod) = (unsafe { LoadLibraryW(PCWSTR(dll.as_ptr())) }) else {
        return;
    };
    if let Some(fp) = unsafe { GetProcAddress(hmod, PCSTR(b"DwmExtendFrameIntoClientArea\0".as_ptr())) } {
        type FnExtend = unsafe extern "system" fn(HWND, *const DwmMargins) -> HRESULT;
        let func: FnExtend = unsafe { std::mem::transmute_copy(&fp) };
        let margins = DwmMargins {
            cx_left_width: 0,
            cx_right_width: 0,
            cy_top_height: 1,
            cy_bottom_height: 0,
        };
        unsafe {
            let _ = func(hwnd, &margins);
        }
    }
}

fn shell_execute_open(file: &str, params: Option<&str>) {
    let op_w = to_wide_null("open");
    let file_w = to_wide_null(file);
    let params_w = params.map(to_wide_null);
    let params_ptr = match &params_w {
        Some(v) => PCWSTR(v.as_ptr()),
        None => PCWSTR::null(),
    };
    unsafe {
        let _ = ShellExecuteW(
            None,
            PCWSTR(op_w.as_ptr()),
            PCWSTR(file_w.as_ptr()),
            params_ptr,
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

fn show_file_open_dialog(
    hwnd: HWND,
    initial_folder: Option<&str>,
    kinds: &[(&str, &[&str])],
) -> Option<PathBuf> {
    let dialog: IFileOpenDialog =
        unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()? };

    let mut owned: Vec<(Vec<u16>, Vec<u16>)> = Vec::with_capacity(kinds.len() + 1);
    for &(filter_name, extensions) in kinds {
        let filter_spec = extensions
            .iter()
            .map(|e| format!("*.{e}"))
            .collect::<Vec<_>>()
            .join(";");
        owned.push((to_wide_null(filter_name), to_wide_null(&filter_spec)));
    }
    owned.push((to_wide_null("All Files"), to_wide_null("*.*")));

    let specs: Vec<COMDLG_FILTERSPEC> = owned
        .iter()
        .map(|(n, s)| COMDLG_FILTERSPEC {
            pszName: PCWSTR(n.as_ptr()),
            pszSpec: PCWSTR(s.as_ptr()),
        })
        .collect();

    unsafe {
        let _ = dialog.SetFileTypes(&specs);
        if let Ok(opts) = dialog.GetOptions() {
            let _ = dialog.SetOptions(opts | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR);
        }
        if let Some(folder) = initial_folder {
            let folder_w = to_wide_null(folder);
            if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(
                PCWSTR(folder_w.as_ptr()),
                None::<&IBindCtx>,
            ) {
                let _ = dialog.SetFolder(&item);
            }
        }
        if dialog.Show(Some(hwnd)).is_err() {
            return None;
        }
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0.cast()));
        path_str.map(PathBuf::from)
    }
}

fn first_media_in_dir(
    dir: &Path,
    saved_video_order: Option<&[String]>,
    saved_music_order: Option<&[String]>,
) -> Option<PathBuf> {
    let mut videos = Vec::new();
    let mut audios = Vec::new();
    for entry in fs::read_dir(dir).ok()?.flatten() {
        if !entry.file_type().map(|ft| ft.is_file()).unwrap_or(false) {
            continue;
        }
        let path = entry.path();
        if is_video_path(&path) {
            videos.push(path);
        } else if is_audio_path(&path) {
            audios.push(path);
        }
    }
    if !videos.is_empty() {
        pick_first_ordered(videos, saved_video_order)
    } else if !audios.is_empty() {
        pick_first_ordered(audios, saved_music_order)
    } else {
        None
    }
}

fn pick_first_ordered(mut files: Vec<PathBuf>, saved_order: Option<&[String]>) -> Option<PathBuf> {
    if let Some(names) = saved_order {
        for wanted in names {
            if let Some(found) = files.iter().find(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.eq_ignore_ascii_case(wanted))
                    .unwrap_or(false)
            }) {
                return Some(found.clone());
            }
        }
    }
    files.sort_by(|a, b| {
        let an = a.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let bn = b.file_name().and_then(|s| s.to_str()).unwrap_or("");
        natural_cmp_ci(an, bn)
    });
    files.into_iter().next()
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

// ---------------------------------------------------------------------------
// Manual COM IDropTarget + dynamic ole32.dll loader (CF_HDROP, zero extra Cargo features)
// ---------------------------------------------------------------------------

const CF_HDROP: u16 = 15;
const DVASPECT_CONTENT: u32 = 1;
const TYMED_HGLOBAL: u32 = 1;
const DROPEFFECT_NONE: u32 = 0;
const DROPEFFECT_COPY: u32 = 1;

const IID_IUNKNOWN: GUID = GUID::from_u128(0x00000000_0000_0000_C000_000000000046);
const IID_IDROPTARGET: GUID = GUID::from_u128(0x00000122_0000_0000_C000_000000000046);

#[repr(C)]
struct FormatEtc {
    cf_format: u16,
    ptd: *mut c_void,
    dw_aspect: u32,
    lindex: i32,
    tymed: u32,
}

#[repr(C)]
struct StgMedium {
    tymed: u32,
    hglobal: *mut c_void,
    unk_for_release: *mut c_void,
}

#[repr(C)]
struct DropTargetVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    drag_enter: unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        u32,
        POINT,
        *mut u32,
    ) -> HRESULT,
    drag_over: unsafe extern "system" fn(*mut c_void, u32, POINT, *mut u32) -> HRESULT,
    drag_leave: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    drop_files: unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        u32,
        POINT,
        *mut u32,
    ) -> HRESULT,
}

#[repr(C)]
struct OleDropTarget {
    vtbl: *const DropTargetVtbl,
    ref_count: AtomicU32,
    hwnd: HWND,
    app_ptr: *const RefCell<App>,
    has_files: bool,
}

static DROP_TARGET_VTBL: DropTargetVtbl = DropTargetVtbl {
    query_interface: dt_query_interface,
    add_ref: dt_add_ref,
    release: dt_release,
    drag_enter: dt_drag_enter,
    drag_over: dt_drag_over,
    drag_leave: dt_drag_leave,
    drop_files: dt_drop,
};

unsafe extern "system" fn dt_query_interface(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    *ppv = ptr::null_mut();
    if riid.is_null() {
        return E_NOINTERFACE;
    }
    let iid = *riid;
    if iid == IID_IUNKNOWN || iid == IID_IDROPTARGET {
        *ppv = this;
        dt_add_ref(this);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "system" fn dt_add_ref(this: *mut c_void) -> u32 {
    let dt = &*(this as *const OleDropTarget);
    dt.ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn dt_release(this: *mut c_void) -> u32 {
    let dt = &*(this as *const OleDropTarget);
    let prev = dt.ref_count.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let _ = Box::from_raw(this as *mut OleDropTarget);
        0
    } else {
        prev - 1
    }
}

unsafe extern "system" fn dt_drag_enter(
    this: *mut c_void,
    data_obj: *mut c_void,
    _key_state: u32,
    pt: POINT,
    effect: *mut u32,
) -> HRESULT {
    let dt = &mut *(this as *mut OleDropTarget);
    let paths = extract_hdrop_paths(data_obj);
    dt.has_files = !paths.is_empty();
    if !effect.is_null() {
        *effect = if dt.has_files {
            DROPEFFECT_COPY
        } else {
            DROPEFFECT_NONE
        };
    }
    if dt.has_files {
        if let Ok(mut app) = (*dt.app_ptr).try_borrow_mut() {
            let (x, y) = screen_point_to_dip(dt.hwnd, pt, app.dpi());
            app.dispatch_ui_event(UiEvent::DragEnter { x, y, paths });
        }
    }
    S_OK
}

unsafe extern "system" fn dt_drag_over(
    this: *mut c_void,
    _key_state: u32,
    pt: POINT,
    effect: *mut u32,
) -> HRESULT {
    let dt = &*(this as *const OleDropTarget);
    if !effect.is_null() {
        *effect = if dt.has_files {
            DROPEFFECT_COPY
        } else {
            DROPEFFECT_NONE
        };
    }
    if dt.has_files {
        if let Ok(mut app) = (*dt.app_ptr).try_borrow_mut() {
            let (x, y) = screen_point_to_dip(dt.hwnd, pt, app.dpi());
            app.dispatch_ui_event(UiEvent::DragOver { x, y });
        }
    }
    S_OK
}

unsafe extern "system" fn dt_drag_leave(this: *mut c_void) -> HRESULT {
    let dt = &mut *(this as *mut OleDropTarget);
    if dt.has_files {
        dt.has_files = false;
        if let Ok(mut app) = (*dt.app_ptr).try_borrow_mut() {
            app.dispatch_ui_event(UiEvent::DragLeave);
        }
    }
    S_OK
}

unsafe extern "system" fn dt_drop(
    this: *mut c_void,
    data_obj: *mut c_void,
    _key_state: u32,
    pt: POINT,
    effect: *mut u32,
) -> HRESULT {
    let dt = &mut *(this as *mut OleDropTarget);
    dt.has_files = false;
    let paths = extract_hdrop_paths(data_obj);
    if !effect.is_null() {
        *effect = if paths.is_empty() {
            DROPEFFECT_NONE
        } else {
            DROPEFFECT_COPY
        };
    }
    if !paths.is_empty() {
        if let Ok(mut app) = (*dt.app_ptr).try_borrow_mut() {
            let (x, y) = screen_point_to_dip(dt.hwnd, pt, app.dpi());
            app.dispatch_ui_event(UiEvent::Drop { x, y, paths });
        }
    }
    S_OK
}

unsafe fn screen_point_to_dip(hwnd: HWND, mut pt: POINT, dpi: f32) -> (f32, f32) {
    let _ = ScreenToClient(hwnd, &mut pt);
    (pt.x as f32 * 96.0 / dpi, pt.y as f32 * 96.0 / dpi)
}

unsafe fn extract_hdrop_paths(data_obj: *mut c_void) -> Vec<PathBuf> {
    if data_obj.is_null() {
        return Vec::new();
    }
    // IDataObject::GetData is vtable slot 3 (after IUnknown's 3 methods).
    let vtbl = *(data_obj as *const *const *const c_void);
    if vtbl.is_null() {
        return Vec::new();
    }
    type FnGetData =
        unsafe extern "system" fn(*mut c_void, *const FormatEtc, *mut StgMedium) -> HRESULT;
    let get_data: FnGetData = std::mem::transmute(*vtbl.add(3));

    let fmt = FormatEtc {
        cf_format: CF_HDROP,
        ptd: ptr::null_mut(),
        dw_aspect: DVASPECT_CONTENT,
        lindex: -1,
        tymed: TYMED_HGLOBAL,
    };
    let mut stg = StgMedium {
        tymed: 0,
        hglobal: ptr::null_mut(),
        unk_for_release: ptr::null_mut(),
    };

    if get_data(data_obj, &fmt, &mut stg).is_err() {
        return Vec::new();
    }

    let mut paths = Vec::new();
    if stg.tymed == TYMED_HGLOBAL && !stg.hglobal.is_null() {
        let hdrop = HDROP(stg.hglobal);
        let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
        for i in 0..count {
            let len = DragQueryFileW(hdrop, i, None);
            if len == 0 {
                continue;
            }
            let mut buf = vec![0u16; (len as usize) + 1];
            let copied = DragQueryFileW(hdrop, i, Some(&mut buf));
            if copied > 0 {
                let s = String::from_utf16_lossy(&buf[..copied as usize]);
                if !s.is_empty() {
                    paths.push(PathBuf::from(s));
                }
            }
        }
    }

    release_stg_medium(&mut stg);
    paths
}

fn load_ole32() -> Option<HMODULE> {
    let name = to_wide_null("ole32.dll");
    unsafe { LoadLibraryW(PCWSTR(name.as_ptr())).ok() }
}

pub fn ole_initialize() -> bool {
    let Some(hmod) = load_ole32() else {
        return false;
    };
    let Some(fp) = (unsafe { GetProcAddress(hmod, PCSTR(b"OleInitialize\0".as_ptr())) }) else {
        return false;
    };
    type FnOleInit = unsafe extern "system" fn(*mut c_void) -> HRESULT;
    let func: FnOleInit = unsafe { std::mem::transmute_copy(&fp) };
    unsafe { func(ptr::null_mut()).is_ok() }
}

pub fn ole_uninitialize() {
    let Some(hmod) = load_ole32() else {
        return;
    };
    if let Some(fp) = unsafe { GetProcAddress(hmod, PCSTR(b"OleUninitialize\0".as_ptr())) } {
        type FnOleUninit = unsafe extern "system" fn();
        let func: FnOleUninit = unsafe { std::mem::transmute_copy(&fp) };
        unsafe { func() };
    }
}

fn register_ole_drop_target(hwnd: HWND, app_ptr: *const RefCell<App>) -> bool {
    let Some(hmod) = load_ole32() else {
        return false;
    };
    let Some(fp) = (unsafe { GetProcAddress(hmod, PCSTR(b"RegisterDragDrop\0".as_ptr())) }) else {
        return false;
    };
    type FnRegDrop = unsafe extern "system" fn(HWND, *mut c_void) -> HRESULT;
    let func: FnRegDrop = unsafe { std::mem::transmute_copy(&fp) };

    let target = Box::new(OleDropTarget {
        vtbl: &DROP_TARGET_VTBL,
        ref_count: AtomicU32::new(1),
        hwnd,
        app_ptr,
        has_files: false,
    });
    let raw = Box::into_raw(target) as *mut c_void;
    let hr = unsafe { func(hwnd, raw) };
    // Release our creation ref; OLE holds its own ref if RegisterDragDrop succeeded.
    unsafe { dt_release(raw) };
    hr.is_ok()
}

fn revoke_ole_drop_target(hwnd: HWND) {
    let Some(hmod) = load_ole32() else {
        return;
    };
    if let Some(fp) = unsafe { GetProcAddress(hmod, PCSTR(b"RevokeDragDrop\0".as_ptr())) } {
        type FnRevoke = unsafe extern "system" fn(HWND) -> HRESULT;
        let func: FnRevoke = unsafe { std::mem::transmute_copy(&fp) };
        unsafe {
            let _ = func(hwnd);
        }
    }
}

unsafe fn release_stg_medium(stg: *mut StgMedium) {
    let Some(hmod) = load_ole32() else {
        return;
    };
    if let Some(fp) = GetProcAddress(hmod, PCSTR(b"ReleaseStgMedium\0".as_ptr())) {
        type FnRelease = unsafe extern "system" fn(*mut StgMedium);
        let func: FnRelease = std::mem::transmute_copy(&fp);
        func(stg);
    }
}

/// Find the video next to a subtitle opened directly from Explorer (e.g. `Movie.fa.srt` -> `Movie.mkv`).
fn matching_video_for_subtitle(sub_path: &Path) -> Option<PathBuf> {
    let dir = sub_path.parent()?;
    let sub_stem = sub_path.file_stem()?.to_str()?.to_ascii_lowercase();
    let rd = fs::read_dir(dir).ok()?;
    let mut videos: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && is_video_path(p))
        .collect();
    videos.sort_by(|a, b| natural_cmp_ci(&a.to_string_lossy(), &b.to_string_lossy()));

    let mut best: Option<(usize, PathBuf)> = None;
    for v in &videos {
        let Some(v_stem) = v.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let vl = v_stem.to_ascii_lowercase();
        let matches = sub_stem == vl
            || (sub_stem.starts_with(&vl)
                && matches!(
                    sub_stem.as_bytes().get(vl.len()),
                    Some(b'.' | b'_' | b'-' | b' ')
                ));
        if matches && best.as_ref().is_none_or(|(len, _)| vl.len() > *len) {
            best = Some((vl.len(), v.clone()));
        }
    }
    if let Some((_, p)) = best {
        return Some(p);
    }
    if videos.len() == 1 {
        return videos.into_iter().next();
    }
    None
}

struct CachedIconicFrame<T> {
    id: u64,
    open_serial: u64,
    captured_at: f64,
    frame: Option<T>,
}

/// Caches the most recent `screenshot-raw` capture for at most `ICONIC_FRAME_TTL_SECS` (500 ms)
/// per `open_serial`, so 33 ms volume-card ticks reuse the decoded frame.
struct IconicFrameCache<T> {
    next_id: u64,
    entry: Option<CachedIconicFrame<T>>,
}

impl<T> Default for IconicFrameCache<T> {
    fn default() -> Self {
        Self {
            next_id: 1,
            entry: None,
        }
    }
}

impl<T> IconicFrameCache<T> {
    fn is_fresh(&self, open_serial: u64, now: f64) -> bool {
        let Some(ref e) = self.entry else {
            return false;
        };
        // One good frame is enough for the whole time the window stays minimized (Sajjad, 2026-12-17: the
        // film need not play in the preview); the cache is cleared on minimize, restore and file change.
        // A failed capture is tried again after ICONIC_FRAME_TTL_SECS.
        e.open_serial == open_serial
            && now >= e.captured_at
            && (e.frame.is_some() || (now - e.captured_at) < ICONIC_FRAME_TTL_SECS)
    }

    fn store(&mut self, open_serial: u64, now: f64, frame: Option<T>) {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.entry = Some(CachedIconicFrame {
            id,
            open_serial,
            captured_at: now,
            frame,
        });
    }

    fn current(&self) -> Option<(u64, &T)> {
        let e = self.entry.as_ref()?;
        e.frame.as_ref().map(|f| (e.id, f))
    }

    fn clear(&mut self) {
        self.entry = None;
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct IconicSnapshot {
    open_serial: u64,
    has_media: bool,
    paused: bool,
    eof_reached: bool,
    music: bool,
    cover_id: Option<u64>,
    cover_done: bool,
    title_hash: u64,
}

fn hash_iconic_title(state_title: &str, track_title: &str, track_artist: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    state_title.hash(&mut h);
    track_title.hash(&mut h);
    track_artist.hash(&mut h);
    h.finish()
}

/// Output of one step of `IconicThumbSchedule`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct IconicThumbStep {
    /// Call `DwmInvalidateIconicBitmaps` immediately.
    invalidate: bool,
    /// Keep the periodic invalidation timer armed (`true`) or stopped (`false`).
    timer_on: bool,
}

/// Pure schedule for invalidating the DWM iconic thumbnail while minimized.
/// Runs only while `minimized && active`; emits one final invalidation when `active` clears
/// while still minimized, then stops with no timer running while idle.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct IconicThumbSchedule {
    running: bool,
}

impl IconicThumbSchedule {
    fn update(&mut self, minimized: bool, active: bool) -> IconicThumbStep {
        if !minimized {
            self.running = false;
            return IconicThumbStep {
                invalidate: false,
                timer_on: false,
            };
        }
        if active {
            self.running = true;
            IconicThumbStep {
                invalidate: true,
                timer_on: true,
            }
        } else if self.running {
            self.running = false;
            IconicThumbStep {
                invalidate: true,
                timer_on: false,
            }
        } else {
            IconicThumbStep {
                invalidate: false,
                timer_on: false,
            }
        }
    }

    fn is_running(&self) -> bool {
        self.running
    }
}

/// Unpack `WM_DWMSENDICONICTHUMBNAIL`'s `lParam` (`HIWORD` = max width, `LOWORD` = max height)
/// and fit `src_w x src_h` inside that box preserving aspect ratio.
fn fit_iconic_thumbnail(src_w: u32, src_h: u32, lparam: isize) -> Option<(u32, u32)> {
    let max_w = ((lparam as usize >> 16) & 0xFFFF) as u32;
    let max_h = (lparam as usize & 0xFFFF) as u32;
    fit_size_in_box(src_w, src_h, max_w, max_h)
}

fn fit_size_in_box(src_w: u32, src_h: u32, max_w: u32, max_h: u32) -> Option<(u32, u32)> {
    if max_w == 0 || max_h == 0 {
        return None;
    }
    if src_w == 0 || src_h == 0 {
        return Some((max_w, max_h));
    }
    let (sw, sh, mw, mh) = (src_w as u64, src_h as u64, max_w as u64, max_h as u64);
    if sw * mh >= sh * mw {
        let h = ((mw * sh + sw / 2) / sw).clamp(1, mh) as u32;
        Some((max_w, h))
    } else {
        let w = ((mh * sw + sh / 2) / sh).clamp(1, mw) as u32;
        Some((w, max_h))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack_thumb_lparam(max_w: u16, max_h: u16) -> isize {
        (((max_w as usize) << 16) | (max_h as usize)) as isize
    }

    #[test]
    fn fit_iconic_thumbnail_unpacks_hiword_width_loword_height() {
        // 16:9 video window fitted into 200x120 (HIWORD=200, LOWORD=120).
        let lp = pack_thumb_lparam(200, 120);
        assert_eq!(fit_iconic_thumbnail(1920, 1080, lp), Some((200, 113)));

        // Swapped max box 120x200 yields 120x68 (proves HIWORD is width, not height).
        let lp_tall = pack_thumb_lparam(120, 200);
        assert_eq!(fit_iconic_thumbnail(1920, 1080, lp_tall), Some((120, 68)));
    }

    #[test]
    fn fit_iconic_thumbnail_preserves_aspect_and_bounds() {
        // Portrait music window (480x600) in 250x120 -> height-limited (96x120).
        assert_eq!(fit_iconic_thumbnail(480, 600, pack_thumb_lparam(250, 120)), Some((96, 120)));
        // Exact match ratio.
        assert_eq!(fit_iconic_thumbnail(960, 540, pack_thumb_lparam(320, 180)), Some((320, 180)));
        // Extreme aspect ratios clamp to at least 1 px and never exceed max box.
        assert_eq!(fit_iconic_thumbnail(10_000, 1, pack_thumb_lparam(200, 120)), Some((200, 1)));
        assert_eq!(fit_iconic_thumbnail(1, 10_000, pack_thumb_lparam(200, 120)), Some((1, 120)));
        // Zero max box returns None; zero source falls back to max box.
        assert_eq!(fit_iconic_thumbnail(960, 540, pack_thumb_lparam(0, 120)), None);
        assert_eq!(fit_iconic_thumbnail(960, 540, pack_thumb_lparam(200, 0)), None);
        assert_eq!(fit_iconic_thumbnail(0, 540, pack_thumb_lparam(200, 120)), Some((200, 120)));
    }

    #[test]
    fn iconic_thumb_schedule_starts_flushes_once_and_stops() {
        let mut sched = IconicThumbSchedule::default();
        assert!(!sched.is_running());

        // Not minimized: never invalidates or arms timer, even when active.
        assert_eq!(sched.update(false, false), IconicThumbStep { invalidate: false, timer_on: false });
        assert_eq!(sched.update(false, true), IconicThumbStep { invalidate: false, timer_on: false });
        assert!(!sched.is_running());

        // Minimized and idle: stays idle, no timer.
        assert_eq!(sched.update(true, false), IconicThumbStep { invalidate: false, timer_on: false });
        assert!(!sched.is_running());

        // Card becomes active while minimized: invalidates and starts timer.
        assert_eq!(sched.update(true, true), IconicThumbStep { invalidate: true, timer_on: true });
        assert!(sched.is_running());

        // Subsequent ticks while active keep invalidating and keep timer on.
        assert_eq!(sched.update(true, true), IconicThumbStep { invalidate: true, timer_on: true });

        // Card disappears: one final invalidation, timer turns off.
        assert_eq!(sched.update(true, false), IconicThumbStep { invalidate: true, timer_on: false });
        assert!(!sched.is_running());

        // Later idle calls do nothing.
        assert_eq!(sched.update(true, false), IconicThumbStep { invalidate: false, timer_on: false });
    }

    #[test]
    fn iconic_thumb_schedule_stops_on_restore_without_invalidation() {
        let mut sched = IconicThumbSchedule::default();
        assert_eq!(sched.update(true, true), IconicThumbStep { invalidate: true, timer_on: true });
        assert!(sched.is_running());

        // Restoring while active stops timer immediately without extra invalidation.
        assert_eq!(sched.update(false, true), IconicThumbStep { invalidate: false, timer_on: false });
        assert!(!sched.is_running());

        // Re-minimizing while idle does not emit a stale final invalidation.
        assert_eq!(sched.update(true, false), IconicThumbStep { invalidate: false, timer_on: false });
    }

    #[test]
    fn iconic_frame_cache_reuses_within_500ms_and_invalidates() {
        let mut cache: IconicFrameCache<&str> = IconicFrameCache::default();
        assert!(!cache.is_fresh(1, 10.0));
        assert_eq!(cache.current(), None);

        cache.store(1, 10.0, Some("f1"));
        let first_id = cache.current().unwrap().0;
        assert!(cache.is_fresh(1, 10.0));
        // 33 ms animation ticks reuse the cached frame until 500 ms has elapsed.
        assert!(cache.is_fresh(1, 10.033));
        assert!(cache.is_fresh(1, 10.499));
        assert_eq!(cache.current(), Some((first_id, &"f1")));

        // A good frame never expires while the same file stays open (one still frame is enough).
        assert!(cache.is_fresh(1, 10.5));
        assert!(cache.is_fresh(1, 600.0));
        cache.store(1, 10.5, Some("f2"));
        let second_id = cache.current().unwrap().0;
        assert_ne!(first_id, second_id);
        assert_eq!(cache.current(), Some((second_id, &"f2")));

        // Different open_serial or backwards clock invalidates immediately.
        assert!(!cache.is_fresh(2, 10.6));
        assert!(!cache.is_fresh(1, 10.4));

        // Failed capture (None) is also held for 500 ms to avoid hammering mpv, returning None.
        cache.store(2, 11.0, None);
        assert!(cache.is_fresh(2, 11.1));
        assert_eq!(cache.current(), None);
        assert!(!cache.is_fresh(2, 11.5));

        cache.clear();
        assert!(!cache.is_fresh(2, 11.1));
        assert_eq!(cache.current(), None);
    }
}
