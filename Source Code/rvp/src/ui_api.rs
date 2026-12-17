//! Contract between the window host (`ui_host.rs`, `app.rs`, `main.rs`) and the UI layer (`src/ui/`).
//! Both sides build against this file exactly. Change it only together on both sides.
//!
//! Rules:
//! - The host owns the window, the engine, settings/resume stores and the composition swap chain.
//! - The UI draws EVERYTHING visible over the video (title/window tabs, bar, popups, start screen,
//!   settings sheet, feedback pills) into the one premultiplied-alpha surface, in DIPs.
//! - The host never handles keyboard shortcuts itself: every key goes to `Ui::event` and the UI maps
//!   it with `core::keymap` (the UI owns keymap.rs). The host only executes the returned `Command`s.
//! - The host calls `paint` once after any event/state change and then every vsync while the last
//!   `PaintResult.animating` was true. If `wake_at` is set, the host sends `UiEvent::Tick` at that
//!   time (one-shot timer) and repaints. Idle = no timers, no frames.

use std::path::PathBuf;
use std::sync::Arc;

use rust_video_player::core::keymap::Modifiers;
use rust_video_player::{CoverArt, Keymap, PlayerState, Settings, Spectrum, TrackInfo};
use windows::Win32::Graphics::Direct2D::ID2D1DeviceContext;
use windows::Win32::Graphics::DirectWrite::IDWriteFactory;

/// One row of "Continue watching" (built by the host from the resume store; missing files removed).
#[derive(Debug, Clone)]
pub struct RecentItem {
    pub path: PathBuf,
    /// File name without extension.
    pub title: String,
    /// Parent folder name only.
    pub folder: String,
    pub position: f64,
    pub duration: f64,
}

/// Extra data the UI needs that is not in `PlayerState`.
pub struct UiData<'a> {
    pub settings: &'a Settings,
    pub keymap: &'a Keymap,
    /// Newest first, at most 6.
    pub recents: &'a [RecentItem],
    /// Display title (no extension) of the next / previous file in the folder playlist.
    pub next_title: Option<&'a str>,
    pub prev_title: Option<&'a str>,
    /// Set (to the resumed position) right after a file was opened at a saved resume point;
    /// the host clears it on the next file open. The UI shows the "Resumed at" pill once per open.
    pub resumed_at: Option<f64>,
    /// Increments on every new file open, so the UI can restart per-file animations.
    pub open_serial: u64,
    /// The libmpv DLL failed to load (show the "Video engine missing" card).
    pub engine_missing: bool,
    pub system_dark: bool,
    pub maximized: bool,
    #[allow(dead_code)]
    pub window_focused: bool,
    /// Windows "Animation effects" is off: replace motion with short cross-fades.
    pub reduced_motion: bool,
    /// Online subtitle search, download and auto sync (owned by the host).
    pub online: &'a OnlineSubs,
    /// Titles of the playlist in play order (`PlayerState::playlist_index` is the current one).
    pub playlist: &'a [String],
    pub update: &'a UpdateView,
    /// Subtitle lines the UI draws now: bottom, top ("" = none).
    pub sub_text: &'a [String; 2],
    /// The song that plays (only when `PlayerState::music`).
    pub music: &'a MusicView,
}

/// What the music view shows. Filled in steps after a song opens, each step with a `StateChanged`.
#[derive(Debug, Clone, Default)]
pub struct MusicView {
    /// `open_serial` this belongs to.
    pub serial: u64,
    pub track: TrackInfo,
    /// `None` until it is read, and for a song without one; `cover_done` tells the two apart.
    pub cover: Option<Arc<CoverArt>>,
    pub cover_done: bool,
    pub spectrum: Option<Arc<Spectrum>>,
    /// Tags of the playlist, same indexes as `UiData::playlist`. Empty or shorter while they are read.
    pub tracks: Vec<TrackInfo>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub enum UpdatePhase {
    /// Not asked yet.
    #[default]
    Idle,
    /// Local build: never checks.
    Off,
    Checking,
    UpToDate,
    Available,
    /// 0..1
    Downloading(f32),
    /// Downloaded; waits because a video is playing. Installs on pause, at the end or when the player closes.
    Ready,
    Installing,
    /// Short user-readable message. With `version` set the download failed, else the check.
    Failed(String),
}

/// Built-in updates (owned by the host).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UpdateView {
    pub phase: UpdatePhase,
    /// Offered version, empty when there is none.
    pub version: String,
    /// What changed, short lines.
    pub notes: Vec<String>,
    /// Bytes this PC will really download (the small update when the engine is unchanged).
    pub size: u64,
    /// Ready, but the other window (films or music) is still open.
    pub other_open: bool,
}

/// One online subtitle result as the UI shows it.
#[derive(Debug, Clone, Default)]
pub struct HitView {
    /// Names the result, the same in every later list.
    pub key: String,
    /// Release name the subtitle was made for.
    pub release: String,
    /// ISO 639-1.
    pub lang: String,
    /// 0 = same release, 1 = same quality, 2 = same title only.
    pub match_kind: u8,
    pub provider: String,
    pub hearing_impaired: bool,
    pub downloads: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub enum SearchState {
    #[default]
    Idle,
    Searching,
    Done,
    /// Short user-readable message.
    Failed(String),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub enum SyncState {
    #[default]
    Idle,
    /// 0..1; `matching` is false while the audio is read.
    Running { fraction: f32, matching: bool },
    /// e.g. "Moved 2.4 s later · fixed 1 cut"; `can_undo` while the backup exists.
    Done { summary: String, can_undo: bool },
    Failed(String),
}

#[derive(Debug, Clone, Default)]
pub struct OnlineSubs {
    /// Video path the results belong to (results for another video are not shown).
    pub for_serial: u64,
    pub search: SearchState,
    pub hits: Vec<HitView>,
    /// Index into `hits` being downloaded, and indexes already loaded.
    pub downloading: Option<usize>,
    pub loaded: Vec<usize>,
    /// Errors of single providers when the others worked (shown as a quiet line).
    pub notes: Vec<String>,
    /// Languages that can still get more results.
    pub pending: Vec<String>,
    pub sync: SyncState,
    /// Place of the subtitle that `sync` is about.
    pub sync_slot: rust_video_player::SubSlot,
    /// Best hit offered on the suggestion card (index into `hits`).
    pub suggestion: Option<usize>,
}

pub struct PaintCx<'a> {
    /// Target is already set and cleared to transparent; BeginDraw/EndDraw are done by the host.
    pub d2d: &'a ID2D1DeviceContext,
    pub dwrite: &'a IDWriteFactory,
    /// Client size in DIPs. The host sets the D2D DPI so the UI draws in DIPs.
    pub width: f32,
    pub height: f32,
    pub dpi: f32,
    pub data: UiData<'a>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

/// All coordinates are client DIPs.
#[derive(Debug, Clone, PartialEq)]
pub enum UiEvent {
    MouseMove { x: f32, y: f32 },
    /// The pointer left the client area (or the window lost the mouse).
    MouseLeave,
    MouseDown { x: f32, y: f32, button: MouseButton, mods: Modifiers },
    MouseUp { x: f32, y: f32, button: MouseButton, mods: Modifiers },
    DoubleClick { x: f32, y: f32, button: MouseButton },
    /// `delta` in wheel notches (+1.0 = one notch away from the user / up).
    Wheel { x: f32, y: f32, delta: f32, mods: Modifiers },
    /// The back / forward button at the side of a mouse.
    SideButton { forward: bool },
    /// Two fingers on a touchpad: how many times farther apart than at the last event.
    Pinch { ratio: f32 },
    /// Win32 virtual-key code and hardware scan code (physical key), so shortcuts work on any layout.
    Key { vk: u16, scan: u16, mods: Modifiers, repeat: bool },
    /// Files dragged over the window (paths of all dragged files).
    DragEnter { x: f32, y: f32, paths: Vec<PathBuf> },
    DragOver { x: f32, y: f32 },
    DragLeave,
    /// Files dropped. The UI decides: video -> OpenFile, subtitle -> AddSubFile, folder -> OpenFile of the folder.
    Drop { x: f32, y: f32, paths: Vec<PathBuf> },
    Resize { width: f32, height: f32 },
    /// The PlayerState changed (engine event, file opened, track change...).
    StateChanged,
    /// The `wake_at` time asked for in the last PaintResult was reached.
    Tick,
    FocusChanged { focused: bool },
    SystemThemeChanged,
    /// Volume changed via mouse wheel over the taskbar button or its thumbnail preview.
    /// `dir` is `+1` (up), `-1` (down), or `0`. Never wakes the chrome bars.
    TaskbarVolume { volume: f64, muted: bool, dir: i8 },
}

/// Result of a paint.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PaintResult {
    /// Paint again on the next vsync.
    pub animating: bool,
    /// Something outside the UI (the picture) moves with it: send `UiEvent::Tick` right after this paint.
    pub tick: bool,
    /// One-shot wake-up at this `now` value (seconds, same clock as `paint(now)`), e.g. idle-hide at +2.5 s.
    pub wake_at: Option<f64>,
    /// Hide the mouse cursor while it is over the client area (idle while playing).
    pub hide_cursor: bool,
}

/// What a point of the client area is, for WM_NCHITTEST of the custom frame.
/// The host maps Caption -> HTCAPTION, Minimize -> HTMINBUTTON, Maximize -> HTMAXBUTTON (Snap Layouts),
/// Close -> HTCLOSE, and adds resize borders (HTLEFT, HTTOP...) itself in a normal window.
/// Video area drags are done by the UI with `Command::WindowStartDrag`, not by HTCAPTION.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitZone {
    Client,
    Caption,
    Minimize,
    Maximize,
    Close,
}

pub trait Ui {
    fn paint(&mut self, cx: &mut PaintCx, st: &PlayerState, now: f64) -> PaintResult;
    fn event(&mut self, ev: UiEvent, st: &PlayerState, data: &UiData, now: f64) -> Vec<rust_video_player::Command>;
    fn hit_test(&self, x: f32, y: f32, st: &PlayerState) -> HitZone;
    /// Whether the taskbar-wheel volume card is currently visible or fading out.
    fn taskbar_vol_active(&self, _now: f64) -> bool {
        false
    }
}

/// Draws nothing (tests, or before the real UI exists).
pub struct NullUi;

impl Ui for NullUi {
    fn paint(&mut self, _cx: &mut PaintCx, _st: &PlayerState, _now: f64) -> PaintResult {
        PaintResult::default()
    }
    fn event(&mut self, _ev: UiEvent, _st: &PlayerState, _data: &UiData, _now: f64) -> Vec<rust_video_player::Command> {
        Vec::new()
    }
    fn hit_test(&self, _x: f32, _y: f32, _st: &PlayerState) -> HitZone {
        HitZone::Client
    }
}
