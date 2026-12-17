//! The UI layer of Rust Video Player: everything drawn over the video (design/decisions.md).
//!
//! `PlayerUi` implements `crate::ui_api::Ui`. It is immediate-mode: `paint` draws the whole
//! surface from the player state plus a set of small tweens, and records hit rectangles that
//! `event` and `hit_test` use. While nothing moves it returns `animating: false` and only asks for
//! one-shot wake-ups (idle hide, pills, Up next), so an idle player costs nothing.

#![allow(dead_code)]

pub mod anim;
mod draw;
mod fit;
pub mod gfx;
mod lists;
mod music;
mod updates;
mod panels;
mod speed;
mod subs;
pub mod theme;
mod zoom;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rust_video_player::core::keymap::{key_from_win32, seek_percent_command, KeyAction, KeyCode, Modifiers, UiAction};
use rust_video_player::{clamp_speed, clamp_video_scale, clamp_volume, SPEED_STEP, is_audio_path, is_subtitle_path, is_video_path, Command, PlayMode, PlayerState, SeekMode, Settings, SubSlot, SubtitleTrack};

use crate::ui_api::{HitZone, MouseButton, PaintCx, PaintResult, RecentItem, Ui, UiData, UiEvent};

use anim::{Clock, Ease, Follow, Tween};
use gfx::{Gfx, Text, P};
use theme::{lerp_pal, palette, Pal};

#[allow(unused_imports)]
pub use theme::stage_rgb;

// ---------------------------------------------------------------- geometry & ids

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct R {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl R {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> R {
        R { x, y, w, h }
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
    pub fn cx(&self) -> f32 {
        self.x + self.w * 0.5
    }
    pub fn cy(&self) -> f32 {
        self.y + self.h * 0.5
    }
    pub fn r(&self) -> f32 {
        self.x + self.w
    }
    pub fn b(&self) -> f32 {
        self.y + self.h
    }
    pub fn inset(&self, d: f32) -> R {
        R::new(self.x + d, self.y + d, self.w - 2.0 * d, self.h - 2.0 * d)
    }
}

/// Popup row groups for `Id::Row`.
pub const G_AUDIO: u8 = 1;
pub const G_SUB: u8 = 2;
pub const G_FILE: u8 = 4;
pub const G_MORE: u8 = 5;
/// Playlist entries.
pub const G_LIST: u8 = 6;
pub const G_LANG: u8 = 7;
/// Online results: the row, its "bottom" button and its "top" button.
pub const G_HIT: u8 = 8;
pub const G_FIT: u8 = 9;
/// The way from the presets to the parts for the hand.
pub const FIT_MANUAL: u16 = 4;

/// A dragged file that is none of ours.
const CANT_PLAY: &str = "Can't play this file";

pub const SUB_SIZES: [u32; 4] = [34, 42, 52, 64];

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Id {
    None,
    // tabs
    TitleTab,
    Pin,
    Gear,
    Min,
    Max,
    Close,
    TabBg,
    // bar
    BarBg,
    Seek,
    Prev,
    Play,
    Next,
    VolIcon,
    VolSlider,
    Time,
    AvBtn,
    SpeedBtn,
    SpeedSlider,
    /// Repeat all / repeat one / shuffle (music).
    ModeBtn,
    FitBtn,
    MoreBtn,
    FullBtn,
    ListBtn,
    // start screen
    Orb,
    Recent(u8),
    RecentX(u8),
    RecentsCard,
    // popups
    PopupBg,
    Row(u8, u16),
    DelayMinus,
    DelayPlus,
    DelayReset,
    MoreBack,
    /// Speed slider in More (narrow window).
    SpeedRow,
    ListSort,
    ListAuto,
    ListFolder,
    DrawerBg,
    DrawerClose,
    /// 0 bottom, 1 top.
    SlotSeg(u8),
    SubFind,
    /// Subtitle or sound from a file of this PC.
    SubFile,
    AudioFile,
    SubLangs,
    SubRetry,
    SubSync,
    SubSwap,
    /// Picture size, each with its axis (0 size, 1 width, 2 height): the film and its edges, one step (true = more), the
    /// value (a click puts it back to 100 %). `FitPad` is the board around the film.
    FitGrab(u8),
    FitStep(u8, bool),
    FitVal(u8),
    FitPad(u8),
    FitReset,
    // overlays
    SugAdd,
    SugClose,
    /// Update button beside the pin; it is there only while an update waits.
    UpdBtn,
    UpdGo,
    UpdLater,
    /// Button in Settings.
    UpdRow,
    /// Keys of tweens only.
    UpdAnim(u8),
    Text(u8, u8),
    ResumeStart,
    ResumePill,
    UpNext,
    UpNextCancel,
    Replay,
    CardPrimary,
    CardSecondary,
    CardBg,
    // sheet
    SheetDim,
    SheetBg,
    SheetClose,
    SheetTab(u8),
    Chip(u8),
    Switch(u8),
    Seg(u8, u8),
    /// Colour samples: 0 text, 1 background.
    Swatch(u8, u8),
    Slider(u8),
    SheetScroll,
}

impl Id {
    fn is_chrome(self) -> bool {
        matches!(
            self,
            Id::TitleTab
                | Id::Pin
                | Id::Gear
                | Id::Min
                | Id::Max
                | Id::Close
                | Id::TabBg
                | Id::BarBg
                | Id::Seek
                | Id::Prev
                | Id::Play
                | Id::Next
                | Id::VolIcon
                | Id::VolSlider
                | Id::Time
                | Id::AvBtn
                | Id::SpeedBtn
                | Id::SpeedSlider
                | Id::ModeBtn
                | Id::FitBtn
                | Id::MoreBtn
                | Id::FullBtn
                | Id::ListBtn
                | Id::SugAdd
                | Id::SugClose
                | Id::UpdBtn
                | Id::UpdGo
                | Id::UpdLater
                | Id::ResumePill
                | Id::ResumeStart
                | Id::UpNext
                | Id::UpNextCancel
        )
    }
    /// Parts of the playlist panel.
    fn is_drawer(self) -> bool {
        matches!(self, Id::DrawerBg | Id::DrawerClose | Id::ListSort | Id::ListAuto | Id::ListFolder | Id::Row(G_LIST, _))
    }
    fn is_popup(self) -> bool {
        !self.is_drawer() && matches!(
            self,
            Id::PopupBg
                | Id::Row(..)
                | Id::DelayMinus
                | Id::DelayPlus
                | Id::DelayReset
                | Id::MoreBack
                | Id::SpeedRow
                | Id::SlotSeg(_)
                | Id::SubFind
                | Id::SubFile
                | Id::AudioFile
                | Id::SubLangs
                | Id::SubRetry
                | Id::SubSync
                | Id::SubSwap
                | Id::FitReset
        ) || self.fit_axis().is_some()
    }
    /// Axis of the picture size that this part changes.
    fn fit_axis(self) -> Option<u8> {
        match self {
            Id::FitGrab(a) | Id::FitStep(a, _) | Id::FitVal(a) | Id::FitPad(a) => Some(a),
            _ => None,
        }
    }
    fn is_sheet(self) -> bool {
        matches!(
            self,
            Id::SheetBg | Id::UpdRow | Id::SheetClose | Id::SheetTab(_) | Id::Chip(_) | Id::Switch(_) | Id::Seg(..) | Id::Swatch(..) | Id::Slider(_) | Id::SheetScroll
        )
    }
    /// Background ids only block clicks; they have no hover look.
    fn is_bg(self) -> bool {
        matches!(
            self,
            Id::None | Id::DrawerBg | Id::TabBg | Id::BarBg | Id::PopupBg | Id::FitPad(_) | Id::SheetBg | Id::SheetDim | Id::CardBg | Id::RecentsCard | Id::ResumePill
        )
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub r: R,
    pub id: Id,
    pub focus: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PopKind {
    /// How the picture sits in the window.
    Fit,
    Av,
    File,
    More,
    /// Playlist.
    List,
}

pub struct Popup {
    pub kind: PopKind,
    /// File menu at the pointer (right-click), else anchored to its button.
    pub at: Option<(f32, f32)>,
    pub open: Tween,
    pub closing: bool,
    pub hl: Option<usize>,
    pub hl_r: [Tween; 4],
    pub hl_a: Tween,
    pub scroll: f32,
    pub scroll_tw: Tween,
    /// Fit: 0 presets, 1 by hand. More: 0 root, 2 picture size, 3 by hand. Av: 0 tracks, 1 online results, 2 languages.
    pub page: u8,
    pub page_tw: Tween,
    pub page_dir: f32,
    pub height_tw: Tween,
    pub opened_at: f64,
    pub rect: R,
}

impl Popup {
    fn new(kind: PopKind, at: Option<(f32, f32)>, now: f64) -> Popup {
        let mut open = Tween::new(0.0);
        open.out(1.0, now, 0.25);
        Popup {
            kind,
            at,
            open,
            closing: false,
            hl: None,
            hl_r: [Tween::new(0.0); 4],
            hl_a: Tween::new(0.0),
            scroll: 0.0,
            scroll_tw: Tween::new(0.0),
            page: 0,
            page_tw: Tween::new(1.0),
            page_dir: 1.0,
            height_tw: Tween::new(0.0),
            opened_at: now,
            rect: R::default(),
        }
    }
    fn set_hl(&mut self, i: usize, r: R, now: f64) {
        let first = self.hl.is_none() || self.hl_a.target() < 0.5;
        self.hl = Some(i);
        let v = [r.x, r.y, r.w, r.h];
        for k in 0..4 {
            if first {
                self.hl_r[k].snap(v[k]);
            } else {
                self.hl_r[k].out(v[k], now, 0.16);
            }
        }
        self.hl_a.out(1.0, now, 0.12);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum DragKind {
    /// Opens: a video, a song or a folder.
    Play(PathBuf),
    Sub(PathBuf),
    /// Sound for the film that plays.
    Audio(PathBuf),
    Bad,
}

pub struct DragInfo {
    pub kind: DragKind,
    pub x: f32,
    pub y: f32,
}

#[derive(Default)]
pub struct Hov {
    pub h: Tween,
    pub p: Tween,
}

pub struct Pill {
    pub text: String,
    pub prev: String,
    pub changed_at: f64,
    /// Start of the fade in; `at` is the last change and starts the way out.
    pub since: f64,
    pub at: f64,
    pub danger: bool,
    pub icon: Option<char>,
    /// Volume pill: level 0..200.
    pub vol: Option<f32>,
    pub clear_error: bool,
}

pub const TB_VOL_FIN: f32 = 0.14;
pub const TB_VOL_HOLD: f32 = 0.95;
pub const TB_VOL_FOUT: f32 = 0.25;

/// Large centered volume indicator shown when scrolling over the taskbar icon or its thumbnail preview.
pub struct TaskbarVol {
    pub volume: f64,
    pub muted: bool,
    /// `+1` up, `-1` down, `0` unchanged.
    pub dir: i8,
    /// Start of fade-in; preserved across consecutive notches so rapid scrolling never flickers.
    pub since: f64,
    /// Time of the most recent notch; fade-out begins after `TB_VOL_HOLD`.
    pub at: f64,
    /// Time of the most recent directional notch, driving the up/down motion.
    pub nudge_at: f64,
}

pub struct Skip {
    pub dir: i8,
    pub total: f64,
    pub at: f64,
}

/// A label that cross-fades / slides when its text changes.
#[derive(Default, Clone)]
pub struct Swap {
    pub cur: String,
    pub prev: String,
    pub at: f64,
}

impl Swap {
    pub fn set(&mut self, s: &str, now: f64) {
        if self.cur != s {
            self.prev = std::mem::replace(&mut self.cur, s.to_string());
            self.at = now;
        }
    }
}

// ---------------------------------------------------------------- state

pub(crate) struct S {
    pub w: f32,
    pub h: f32,
    pub dpi: f32,
    pub hits: Vec<Hit>,
    pub pop_rows: Vec<(Id, R)>,
    pub seek_geom: Option<(f32, f32, f32)>,
    pub vol_geom: Option<(f32, f32)>,
    pub sheet_geom: Option<(R, f32, f32)>,

    // pointer
    pub mx: f32,
    pub my: f32,
    pub pointer_in: bool,
    pub hover: Id,
    pub pressed: Id,
    pub hov: HashMap<Id, Hov>,
    pub swallow: bool,
    pub press_video: Option<(f32, f32)>,
    pub wheel_acc: f32,
    /// Size, at which the film on the board is as wide and as high as the window.
    pub fit_edge: (f64, f64),
    /// Picture size on its way.
    pub zoom: Option<zoom::Glide>,

    // focus (keyboard)
    pub focus: Option<Id>,
    pub focus_vis: bool,
    pub focus_r: [Tween; 4],
    pub focus_a: Tween,

    // tooltip
    pub tip_id: Id,
    pub tip_since: f64,
    pub tip_text: String,
    pub tip_key: String,
    pub tip_anchor: R,
    pub tip_below: bool,
    pub tip_vis: Tween,
    pub tip_x: Tween,
    pub tip_y: Tween,
    pub tip_left_at: f64,
    pub tip_block: Id,

    // chrome
    pub chrome_on: bool,
    pub chrome_tw: Tween,
    pub last_act: f64,
    pub sub_tw: Tween,
    /// Fill, stretch, original weights (0..1) for the bar icon morph.
    pub fit_tw: [Tween; 3],
    pub fit_custom_tw: Tween,
    pub sub_sent: u32,
    pub sheet_shift: Tween,

    // theme
    pub theme_cur: String,
    pub theme_dark: bool,
    pub pal_from: Pal,
    pub pal_to: Pal,
    pub theme_tw: Tween,
    pub pending_theme: Option<String>,

    // per file
    pub serial: u64,
    pub had_media: bool,
    pub from_start: bool,
    pub title: Swap,
    pub cover_tw: Tween,
    pub dim_tw: Tween,
    pub load_since: Option<f64>,
    pub spin_tw: Tween,
    pub start_tw: Tween,
    pub start_t0: f64,
    pub start_seen: bool,

    // glyph swaps
    pub play_tw: Tween,
    pub full_tw: Tween,
    pub max_tw: Tween,
    pub pin_tw: Tween,
    pub sub_on_tw: Tween,

    // bar
    pub item_vis: HashMap<Id, Tween>,
    pub item_w: HashMap<Id, Tween>,
    pub time: Swap,
    pub time_remaining: bool,
    pub speed_txt: Swap,
    /// The slider beside the number is open.
    pub speed_on: bool,
    pub speed_open: Tween,
    pub speed_drag: bool,
    pub speed_knob: Tween,
    /// Place of the thumb, 0..=1.
    pub speed_disp: Tween,
    pub speed_geom: Option<(f32, f32)>,

    // seek
    pub seek_hover: bool,
    pub seek_grow: Tween,
    pub seek_drag: bool,
    pub seek_drag_x0: f32,
    pub seek_drag_moved: bool,
    pub drag_frac: f64,
    pub drag_was_playing: bool,
    pub last_scrub: f64,
    pub pending_seek: Option<(f64, f64)>,
    pub glide: Option<(f64, f64, f64)>,
    pub tip_follow: Follow,
    pub seek_tip_a: Tween,

    // volume
    pub vol_hover: bool,
    pub vol_open: Tween,
    pub vol_left_at: f64,
    pub vol_drag: bool,
    pub vol_disp: Tween,
    pub vol_knob: Tween,
    pub vol_glyph: (char, char, f64),

    // popups and sheet
    pub pop: Option<Popup>,
    pub pop_old: Option<Popup>,
    pub sheet_open: bool,
    pub sheet_tw: Tween,
    pub sheet_tab: u8,
    pub tab_tw: Tween,
    pub tab_at: f64,
    pub sheet_scroll: f32,
    pub sheet_scroll_tw: Tween,
    pub scroll_shown: f64,
    pub sheet_content_h: f32,
    pub scroll_drag: Option<(f32, f32)>,
    pub slider_drag: Option<u8>,
    /// Left and right end of the tracks.
    pub slider_geom: [(f32, f32); 3],
    /// Picture size: the film in the hand, the step button that is held down.
    pub fit_pull: Option<fit::Pull>,
    pub fit_held: Option<fit::Hold>,
    /// How far the board lets the real film through.
    pub fit_ghost: Tween,
    pub fit_last: u8,
    /// Middle of the small screen and half of the film at 100 %.
    pub fit_geom: (f32, f32, f32, f32),
    /// Subtitles on the picture: bottom, top.
    pub sub_view: [subs::SubView; 2],
    /// Until then an example shows the look that was just chosen.
    pub sub_sample: f64,
    pub chip_sel: Tween,

    // feedback
    pub flash: Option<(f64, bool)>,
    pub skip: Option<Skip>,
    pub pill: Option<Pill>,
    pub pill_vol: Tween,
    pub tb_vol: Option<TaskbarVol>,
    pub tb_vol_tw: Tween,
    pub resume_at: Option<f64>,
    pub resume_pos: f64,
    pub resume_serial: u64,
    pub resume_done: bool,
    pub upnext_at: Option<f64>,
    pub upnext_tw: Tween,
    pub upnext_cancel: u64,
    pub upnext_fired: u64,
    pub replay_tw: Tween,
    pub err_seen: Option<String>,
    pub err_fatal: bool,
    pub err_tw: Tween,
    pub err_at: f64,
    pub retry_at: Option<f64>,
    pub shake_at: f64,
    pub engine_tw: Tween,

    // drag and drop
    pub drag: Option<DragInfo>,
    pub drag_tw: Tween,
    pub drag_since: f64,
    pub bad_at: f64,

    // start screen
    pub recent_y: HashMap<PathBuf, Tween>,
    pub ghost: Option<(RecentItem, f32, f64)>,
    pub last_recents: Vec<PathBuf>,

    pub hide_cursor: bool,
    /// Bar rectangle of the last frame (popups open above it).
    pub bar_r: R,
    /// Small per-control tweens (selection rings, open tints, segmented thumbs).
    pub sel: HashMap<Id, Tween>,
    pub delay_txt: Swap,
    pub last_full: bool,

    // playlist and subtitle places
    /// Place and tags of every row that was seen.
    pub pl_y: HashMap<(String, usize), [Tween; 2]>,
    pub pl_row: f32,
    pub pl_drag: Option<lists::PlDrag>,
    /// Online results, one list per language.
    pub hit_lists: HashMap<String, lists::HitList>,
    /// The playlist panel; stays open until it is closed.
    pub drawer: Option<Popup>,
    pub dr_rows: Vec<(Id, R)>,
    pub dr_cur: Option<usize>,
    /// List area of the playlist and its scroll offset.
    pub pl_view: (R, f32),
    pub sub_slot: SubSlot,
    pub drop_tw: Tween,
    pub sug_tw: Tween,
    pub sug_at: Option<(u64, f64)>,
    pub sug_text: (String, String),
    pub sync_seen: crate::ui_api::SyncState,
    pub loaded_seen: usize,
    pub upd_tw: Tween,
    pub upd_open: bool,
    pub upd_seen: crate::ui_api::UpdateView,
    pub mus: music::Music,
    /// Play mode glyphs: now, before, since when.
    pub mode_glyph: (char, char, f64),
    pub mode_on: Tween,
}

impl S {
    fn new() -> S {
        S {
            w: 960.0,
            h: 540.0,
            dpi: 96.0,
            hits: Vec::new(),
            pop_rows: Vec::new(),
            seek_geom: None,
            vol_geom: None,
            sheet_geom: None,
            mx: -1.0,
            my: -1.0,
            pointer_in: false,
            hover: Id::None,
            pressed: Id::None,
            hov: HashMap::new(),
            swallow: false,
            press_video: None,
            wheel_acc: 0.0,
            fit_edge: (1.0, 1.0),
            zoom: None,
            focus: None,
            focus_vis: false,
            focus_r: [Tween::new(0.0); 4],
            focus_a: Tween::new(0.0),
            tip_id: Id::None,
            tip_since: 0.0,
            tip_text: String::new(),
            tip_key: String::new(),
            tip_anchor: R::default(),
            tip_below: false,
            tip_vis: Tween::new(0.0),
            tip_x: Tween::new(0.0),
            tip_y: Tween::new(0.0),
            tip_left_at: -10.0,
            tip_block: Id::None,
            chrome_on: true,
            chrome_tw: Tween::new(1.0),
            last_act: 0.0,
            sub_tw: Tween::new(0.0),
            fit_tw: [Tween::new(0.0), Tween::new(0.0), Tween::new(0.0)],
            fit_custom_tw: Tween::new(0.0),
            sub_sent: u32::MAX,
            sheet_shift: Tween::new(0.0),
            theme_cur: String::new(),
            theme_dark: false,
            pal_from: theme::FROST,
            pal_to: theme::FROST,
            theme_tw: Tween::new(1.0),
            pending_theme: None,
            serial: u64::MAX,
            had_media: false,
            from_start: true,
            title: Swap::default(),
            cover_tw: Tween::new(0.0),
            dim_tw: Tween::new(0.0),
            load_since: None,
            spin_tw: Tween::new(0.0),
            start_tw: Tween::new(1.0),
            start_t0: f64::NAN,
            start_seen: false,
            play_tw: Tween::new(0.0),
            full_tw: Tween::new(0.0),
            max_tw: Tween::new(0.0),
            pin_tw: Tween::new(0.0),
            sub_on_tw: Tween::new(0.0),
            item_vis: HashMap::new(),
            item_w: HashMap::new(),
            time: Swap::default(),
            time_remaining: false,
            speed_txt: Swap::default(),
            speed_on: false,
            speed_open: Tween::new(0.0),
            speed_drag: false,
            speed_knob: Tween::new(0.0),
            speed_disp: Tween::new(0.5),
            speed_geom: None,
            seek_hover: false,
            seek_grow: Tween::new(0.0),
            seek_drag: false,
            seek_drag_x0: 0.0,
            seek_drag_moved: false,
            drag_frac: 0.0,
            drag_was_playing: false,
            last_scrub: 0.0,
            pending_seek: None,
            glide: None,
            tip_follow: Follow::default(),
            seek_tip_a: Tween::new(0.0),
            vol_hover: false,
            vol_open: Tween::new(0.0),
            vol_left_at: -10.0,
            vol_drag: false,
            vol_disp: Tween::new(100.0),
            vol_knob: Tween::new(0.0),
            vol_glyph: (gfx::ic::VOL3, gfx::ic::VOL3, -10.0),
            pop: None,
            pop_old: None,
            sheet_open: false,
            sheet_tw: Tween::new(0.0),
            sheet_tab: 0,
            tab_tw: Tween::new(0.0),
            tab_at: -10.0,
            sheet_scroll: 0.0,
            sheet_scroll_tw: Tween::new(0.0),
            scroll_shown: -10.0,
            sheet_content_h: 0.0,
            scroll_drag: None,
            slider_drag: None,
            slider_geom: Default::default(),
            fit_pull: None,
            fit_held: None,
            fit_ghost: Tween::new(0.0),
            fit_last: 0,
            fit_geom: Default::default(),
            sub_view: Default::default(),
            sub_sample: 0.0,
            chip_sel: Tween::new(0.0),
            flash: None,
            skip: None,
            pill: None,
            pill_vol: Tween::new(0.0),
            tb_vol: None,
            tb_vol_tw: Tween::new(0.0),
            resume_at: None,
            resume_pos: 0.0,
            resume_serial: u64::MAX,
            resume_done: false,
            upnext_at: None,
            upnext_tw: Tween::new(0.0),
            upnext_cancel: u64::MAX,
            upnext_fired: u64::MAX,
            replay_tw: Tween::new(0.0),
            err_seen: None,
            err_fatal: false,
            err_tw: Tween::new(0.0),
            err_at: -10.0,
            retry_at: None,
            shake_at: -10.0,
            engine_tw: Tween::new(0.0),
            drag: None,
            drag_tw: Tween::new(0.0),
            drag_since: -10.0,
            bad_at: -10.0,
            recent_y: HashMap::new(),
            ghost: None,
            last_recents: Vec::new(),
            hide_cursor: false,
            bar_r: R::new(12.0, 452.0, 936.0, 76.0),
            sel: HashMap::new(),
            delay_txt: Swap::default(),
            last_full: false,
            pl_y: HashMap::new(),
            pl_row: lists::TRACK_H,
            pl_drag: None,
            hit_lists: HashMap::new(),
            drawer: None,
            dr_rows: Vec::new(),
            dr_cur: None,
            pl_view: (R::default(), 0.0),
            sub_slot: SubSlot::Bottom,
            drop_tw: Tween::new(0.0),
            sug_tw: Tween::new(0.0),
            sug_at: None,
            sug_text: Default::default(),
            sync_seen: Default::default(),
            loaded_seen: 0,
            upd_tw: Tween::new(0.0),
            upd_open: false,
            upd_seen: Default::default(),
            mus: music::Music::new(),
            mode_glyph: (gfx::ic::REPEAT_ALL, gfx::ic::REPEAT_ALL, -10.0),
            mode_on: Tween::new(0.0),
        }
    }

    // ------------------------------------------------------------ helpers

    pub fn hov(&mut self, id: Id) -> &mut Hov {
        self.hov.entry(id).or_default()
    }

    /// (hover 0..1, press 0..1) for this frame.
    pub fn hp(&self, id: Id, c: &Clock) -> (f32, f32) {
        match self.hov.get(&id) {
            Some(h) => (h.h.get(c), h.p.get(c)),
            None => (0.0, 0.0),
        }
    }

    pub fn hit(&mut self, r: R, id: Id, focus: bool) {
        self.hits.push(Hit { r, id, focus });
    }

    fn hit_id(&self, x: f32, y: f32) -> Id {
        self.hits
            .iter()
            .rev()
            .find(|h| h.r.contains(x, y))
            .map(|h| h.id)
            .unwrap_or(Id::None)
    }

    fn hit_rect(&self, id: Id) -> Option<R> {
        self.hits.iter().rev().find(|h| h.id == id).map(|h| h.r)
    }

    fn set_hover(&mut self, id: Id, now: f64) {
        if id == self.hover {
            return;
        }
        let old = self.hover;
        if !old.is_bg() {
            self.hov(old).h.out(0.0, now, 0.16);
        }
        self.hover = id;
        if !id.is_bg() {
            self.hov(id).h.out(1.0, now, 0.12);
        }
    }

    fn press(&mut self, id: Id, now: f64) {
        self.pressed = id;
        if !id.is_bg() {
            self.hov(id).p.to(1.0, now, 0.08, Ease::Out);
        }
    }

    fn release(&mut self, now: f64) {
        let id = std::mem::replace(&mut self.pressed, Id::None);
        if !id.is_bg() {
            self.hov(id).p.to(0.0, now, 0.32, Ease::Spring);
        }
    }

    pub fn pal(&self, now: f64) -> Pal {
        lerp_pal(&self.pal_from, &self.pal_to, self.theme_tw.at(now))
    }

    fn effective_theme(&self, data: &UiData) -> String {
        self.pending_theme.clone().unwrap_or_else(|| data.settings.theme_id.clone())
    }

    fn wake_bar(&mut self, now: f64) {
        self.last_act = now;
    }

    /// A seek without the pointer keeps bars that are there, but never brings them up.
    fn keep_bar(&mut self, now: f64) {
        if self.chrome_on {
            self.wake_bar(now);
        }
    }

    // ------------------------------------------------------------ state sync

    fn sync(&mut self, st: &PlayerState, data: &UiData, now: f64) {
        anim::set_reduced(data.reduced_motion);

        // Theme (cross-fade 300 ms; System follows Windows live).
        if let Some(p) = &self.pending_theme {
            if *p == data.settings.theme_id {
                self.pending_theme = None;
            }
        }
        let tid = self.effective_theme(data);
        if tid != self.theme_cur || (tid == "system" && data.system_dark != self.theme_dark) {
            let target = palette(&tid, data.system_dark);
            if self.theme_cur.is_empty() {
                self.pal_from = target;
                self.pal_to = target;
                self.theme_tw.snap(1.0);
            } else {
                self.pal_from = self.pal(now);
                self.pal_to = target;
                self.theme_tw.snap(0.0);
                self.theme_tw.to(1.0, now, 0.3, Ease::InOut);
            }
            self.theme_cur = tid;
            self.theme_dark = data.system_dark;
        }

        // A new file was opened.
        if data.open_serial != self.serial {
            let first = self.serial == u64::MAX;
            self.serial = data.open_serial;
            if st.has_media() {
                self.from_start = !self.had_media;
                if self.from_start && !first {
                    self.cover_tw.snap(1.0);
                    self.start_tw.out(0.0, now, 0.35);
                } else if self.from_start {
                    self.cover_tw.snap(1.0);
                    self.start_tw.snap(0.0);
                }
                if self.from_start || self.chrome_on {
                    self.last_act = now;
                }
                self.skip = None;
                self.pending_seek = None;
                self.glide = None;
                self.upnext_at = None;
                self.upnext_tw.snap(0.0);
                self.replay_tw.snap(0.0);
                self.resume_done = false;
                self.loaded_seen = 0;
                self.sub_slot = SubSlot::Bottom;
                // The playlist stays open: he may be trying one video after the other.
                self.close_popup(now);
            }
        }
        let pal = self.pal_to;
        self.mus.sync(st, data, &pal, self.from_start, now);
        if st.has_media() {
            let song = if st.music { self.mus.tab_title(self.w) } else { None };
            // The name of a song comes a moment later; the old one stays until then.
            if song.is_some() || !st.music || self.title.cur.is_empty() {
                self.title.set(song.as_deref().unwrap_or(&st.title), now);
            }
        }
        if !st.has_media() {
            self.tb_vol = None;
            if self.had_media || !self.start_seen {
                // Back on the start screen (or first start): replay the entry motion.
                self.start_t0 = now;
                self.start_seen = true;
                self.start_tw.snap(1.0);
                self.cover_tw.snap(0.0);
                self.dim_tw.snap(0.0);
                self.recent_y.clear();
                self.close_popup(now);
                self.close_drawer(now);
            }
        }
        self.had_media = st.has_media();

        // Stage cover while the first frame is not there yet (opened from the start screen).
        let cover = st.has_media() && st.video_size.is_none() && (st.loading || st.error.is_some()) && self.from_start;
        self.cover_tw.out(if cover { 1.0 } else { 0.0 }, now, 0.25);
        let dim = st.has_media() && st.loading && !self.from_start;
        self.dim_tw.out(if dim { 0.3 } else { 0.0 }, now, 0.2);

        // Loading spinner (only after 250 ms).
        let loading = st.has_media() && (st.loading || st.buffering) && st.error.is_none();
        match (loading, self.load_since) {
            (true, None) => self.load_since = Some(now),
            (false, Some(_)) => self.load_since = None,
            _ => {}
        }

        // Resume pill, once per open.
        if let Some(pos) = data.resumed_at.filter(|_| !st.music) {
            if self.resume_serial != data.open_serial && st.has_media() {
                self.resume_serial = data.open_serial;
                self.resume_at = Some(now);
                self.resume_pos = pos;
            }
        }

        // Up next / Replay at the end of a file.
        // Not for music: the host starts the next song by itself.
        let want_up = st.has_media()
            && !st.music
            && st.eof_reached
            && st.has_next
            && data.settings.auto_next
            && self.upnext_cancel != data.open_serial
            && self.upnext_fired != data.open_serial
            && st.error.is_none();
        if want_up && self.upnext_at.is_none() {
            self.upnext_at = Some(now);
            self.upnext_tw.out(1.0, now, 0.3);
        } else if !want_up && self.upnext_at.is_some() {
            self.upnext_at = None;
            self.upnext_tw.out(0.0, now, 0.25);
        }
        let replay = st.has_media() && !st.music && st.eof_reached && self.upnext_at.is_none() && st.error.is_none();
        self.replay_tw.to(if replay { 1.0 } else { 0.0 }, now, if replay { 0.3 } else { 0.2 }, Ease::Spring);

        self.sync_online(data, now);

        // Errors: a file that cannot play gets the card; small failures get a red pill.
        if st.error != self.err_seen {
            self.err_seen = st.error.clone();
            match &st.error {
                Some(e) => {
                    let fatal = st.has_media() && st.duration <= 0.0;
                    self.err_fatal = fatal;
                    if fatal {
                        self.err_at = now;
                        self.err_tw.out(1.0, now, 0.3);
                    } else {
                        self.show_pill(e, None, None, true, now);
                        if let Some(p) = &mut self.pill {
                            p.clear_error = true;
                        }
                    }
                }
                None => {
                    self.err_fatal = false;
                    self.err_tw.out(0.0, now, 0.2);
                }
            }
        }
        if !st.has_media() && self.err_fatal {
            self.err_fatal = false;
            self.err_tw.snap(0.0);
        }

        // Engine card.
        self.engine_tw.out(if data.engine_missing { 1.0 } else { 0.0 }, now, 0.3);
        if let Some(t) = self.retry_at {
            if !data.engine_missing {
                self.retry_at = None;
            } else if now - t > 0.7 {
                self.retry_at = None;
                self.shake_at = now;
            }
        }

        // Full screen switched: if bars were already visible, ride them back in and idle-hide as usual.
        if st.fullscreen != self.last_full {
            self.last_full = st.fullscreen;
            if st.has_media() && self.serial != u64::MAX && self.chrome_on {
                self.chrome_tw.snap(0.0);
                self.chrome_tw.out(1.0, now, 0.25);
                self.chrome_on = true;
                self.last_act = now;
            }
        }

        // Glyph states.
        self.play_tw.out(if st.has_media() && !st.paused && !st.eof_reached { 1.0 } else { 0.0 }, now, 0.25);
        self.full_tw.out(if st.fullscreen { 1.0 } else { 0.0 }, now, 0.25);
        self.max_tw.out(if data.maximized || st.fullscreen { 1.0 } else { 0.0 }, now, 0.25);
        self.pin_tw.to(if st.always_on_top { 1.0 } else { 0.0 }, now, 0.35, Ease::Spring);
        self.sub_on_tw.out(if st.subtitle_tracks.iter().any(|t| t.selected || t.selected_top) { 1.0 } else { 0.0 }, now, 0.25);
        let fit_mode = panels::fit_index(data.settings);
        let fit_custom = fit_mode != 0 || st.has_custom_video_scale();
        if st.has_media() {
            self.fit_custom_tw.out(if fit_custom { 1.0 } else { 0.0 }, now, 0.22);
        } else {
            self.fit_custom_tw.snap(if fit_custom { 1.0 } else { 0.0 });
        }
        for (i, t) in self.fit_tw.iter_mut().enumerate() {
            let to = if fit_mode == i + 1 { 1.0 } else { 0.0 };
            if st.has_media() {
                t.out(to, now, 0.22);
            } else {
                t.snap(to);
            }
        }
        if !self.vol_drag {
            let v = if st.muted { 0.0 } else { st.volume as f32 };
            self.vol_disp.out(v, now, 0.2);
        }
        if !self.speed_drag {
            self.speed_disp.out(speed::place(st.speed), now, 0.2);
        }
        let sheet_shift = if (self.sheet_open || self.drawer_open()) && self.w >= 720.0 { 1.0 } else { 0.0 };
        self.sheet_shift.out(sheet_shift, now, 0.25);

        // Pending seek done once the engine is there.
        if let Some((target, t0)) = self.pending_seek {
            if (st.position - target).abs() < 1.5 || now - t0 > 1.2 {
                self.pending_seek = None;
            }
        }
    }

    fn chrome_target(&self, st: &PlayerState, data: &UiData, now: f64) -> bool {
        if !st.has_media() || data.engine_missing {
            return true;
        }
        let busy = self.pop.is_some()
            || self.upd_open
            || self.sheet_open
            || self.drawer_open()
            || self.seek_drag
            || self.vol_drag
            || self.speed_drag
            || self.speed_on
            || self.fit_pull.is_some()
            || self.fit_held.is_some()
            || self.drag.is_some()
            || self.press_video.is_some()
            || (self.pointer_in && self.hover.is_chrome());
        if busy {
            return true;
        }
        if !st.is_playing() {
            if st.eof_reached || st.error.is_some() {
                return true;
            }
            // Paused with the setting off, or loading between tracks: the bars idle-hide as while playing.
        }
        now < self.last_act + 2.5
    }

    fn update_chrome(&mut self, st: &PlayerState, data: &UiData, now: f64, out: &mut Vec<Command>) {
        let vis = self.chrome_target(st, data, now);
        if vis != self.chrome_on {
            self.chrome_on = vis;
            if vis {
                self.chrome_tw.out(1.0, now, 0.2);
            } else {
                self.chrome_tw.out(0.0, now, 0.35);
                self.tip_vis.out(0.0, now, 0.12);
            }
        }
        let bar_m = if st.fullscreen { 16.0 } else { 12.0 };
        let target = if vis && st.has_media() && !st.music { 76.0 + bar_m + 8.0 } else { 0.0 };
        self.sub_tw.out(target, now, 0.25);
        let px = (self.sub_tw.at(now) * self.dpi / 96.0).round() as u32;
        if px != self.sub_sent && st.has_media() {
            self.sub_sent = px;
            out.push(Command::SetSubMargin { margin_px: px });
        } else if !st.has_media() {
            self.sub_sent = px;
        }
        self.hide_cursor = st.is_playing() && !self.chrome_on && self.pointer_in && self.pop.is_none() && !self.upd_open && !self.sheet_open && !self.drawer_open();
    }

    fn timers(&mut self, st: &PlayerState, data: &UiData, now: f64, out: &mut Vec<Command>) {
        self.fit_tick(st, now, out);
        self.zoom_tick(st, data, now, out);
        if let Some(t0) = self.upnext_at {
            if now >= t0 + 5.0 && st.has_next {
                self.upnext_fired = data.open_serial;
                self.upnext_at = None;
                self.upnext_tw.out(0.0, now, 0.25);
                out.push(Command::Next);
            }
        }
        if let Some((serial, at)) = self.sug_at {
            if serial == data.open_serial && now >= at + lists::SUGGEST_S && self.sug_tw.target() > 0.5 {
                self.activate(Id::SugClose, st, data, now, out);
            }
        }
        if let Some(p) = &mut self.pill {
            if p.clear_error && now >= p.at + 1.6 {
                p.clear_error = false;
                out.push(Command::ClearError);
            }
        }
        if let Some(tv) = &self.tb_vol {
            if now >= tv.at + (TB_VOL_HOLD + TB_VOL_FOUT) as f64 {
                self.tb_vol = None;
            }
        }
    }

    // ------------------------------------------------------------ feedback

    pub fn show_pill(&mut self, text: &str, icon: Option<char>, vol: Option<f32>, danger: bool, now: f64) {
        let visible = self.pill.as_ref().map(|p| now - p.at < 1.6).unwrap_or(false);
        match &mut self.pill {
            Some(p) if visible => {
                if p.text != text {
                    p.prev = std::mem::replace(&mut p.text, text.to_string());
                    p.changed_at = now;
                }
                // Already on its way out: back in from where it is.
                let gone = ((now - p.at - 1.38) / 0.25).clamp(0.0, 1.0);
                if gone > 0.0 {
                    p.since = now - 0.18 * (1.0 - gone);
                }
                p.at = now;
                p.danger = danger;
                p.icon = icon;
                p.vol = vol;
            }
            _ => {
                self.pill = Some(Pill {
                    text: text.to_string(),
                    prev: String::new(),
                    changed_at: -10.0,
                    since: now,
                    at: now,
                    danger,
                    icon,
                    vol,
                    clear_error: false,
                });
                if let Some(v) = vol {
                    self.pill_vol.snap(v);
                }
            }
        }
        if let Some(v) = vol {
            self.pill_vol.out(v, now, 0.18);
        }
    }

    fn vol_pill(&mut self, vol: f64, muted: bool, now: f64) {
        let icon = vol_glyph(vol, muted);
        let text = if muted { "Muted".to_string() } else { format!("{}%", vol.round() as i64) };
        self.show_pill(&text, Some(icon), Some(if muted { 0.0 } else { vol as f32 }), false, now);
    }

    fn show_taskbar_vol(&mut self, volume: f64, muted: bool, dir: i8, prev: f32, now: f64) {
        let target = if muted { 0.0 } else { volume as f32 };
        let total_after = (TB_VOL_HOLD + TB_VOL_FOUT) as f64;
        let visible = self.tb_vol.as_ref().map(|v| now - v.at < total_after).unwrap_or(false);
        match &mut self.tb_vol {
            Some(v) if visible => {
                // Already fading out: resume fade-in from its current visibility.
                let gone = ((now - v.at - TB_VOL_HOLD as f64) / TB_VOL_FOUT as f64).clamp(0.0, 1.0);
                if gone > 0.0 {
                    v.since = now - TB_VOL_FIN as f64 * (1.0 - gone);
                }
                v.at = now;
                v.volume = volume;
                v.muted = muted;
                if dir != 0 {
                    v.dir = dir;
                    v.nudge_at = now;
                }
            }
            _ => {
                self.tb_vol = Some(TaskbarVol {
                    volume,
                    muted,
                    dir,
                    since: now,
                    at: now,
                    nudge_at: now,
                });
                self.tb_vol_tw.snap(prev);
            }
        }
        self.tb_vol_tw.out(target, now, 0.16);
    }

    fn toggle_pause(&mut self, st: &PlayerState, now: f64, out: &mut Vec<Command>) {
        if !st.has_media() {
            return;
        }
        if st.eof_reached {
            out.push(Command::SeekAbs {
                seconds: 0.0,
                mode: SeekMode::Exact,
            });
            out.push(Command::SetPaused { paused: false });
            self.flash = Some((now, false));
            return;
        }
        // The flash shows the NEW state: pause glyph when we pause.
        self.flash = Some((now, !st.paused));
        out.push(Command::TogglePause);
    }

    fn skip_pill(&mut self, secs: f64, now: f64) {
        let dir: i8 = if secs < 0.0 { -1 } else { 1 };
        match &mut self.skip {
            Some(s) if s.dir == dir && now - s.at < 0.9 => {
                s.total += secs.abs();
                s.at = now;
            }
            _ => {
                self.skip = Some(Skip {
                    dir,
                    total: secs.abs(),
                    at: now,
                })
            }
        }
    }

    // ------------------------------------------------------------ popups and sheet

    /// Closes whatever floats over the film: a popup or the update card.
    pub fn close_popup(&mut self, now: f64) {
        self.pl_drag = None;
        (self.fit_pull, self.fit_held) = (None, None);
        self.upd_open = false;
        if let Some(mut p) = self.pop.take() {
            p.closing = true;
            p.open.out(0.0, now, 0.16);
            self.pop_old = Some(p);
        }
    }

    pub fn drawer_open(&self) -> bool {
        self.drawer.as_ref().map(|d| !d.closing).unwrap_or(false)
    }

    pub fn close_drawer(&mut self, now: f64) {
        self.pl_drag = None;
        if let Some(d) = self.drawer.as_mut().filter(|d| !d.closing) {
            d.closing = true;
            d.open.out(0.0, now, 0.2);
        }
    }

    pub fn toggle_drawer(&mut self, now: f64) {
        self.close_popup(now);
        self.tip_vis.out(0.0, now, 0.1);
        if self.drawer_open() {
            return self.close_drawer(now);
        }
        self.close_sheet(now);
        match self.drawer.as_mut() {
            // Still sliding out: turn around.
            Some(d) => {
                d.closing = false;
                d.open.out(1.0, now, 0.22);
            }
            None => self.drawer = Some(Popup::new(PopKind::List, None, now)),
        }
    }

    fn toggle_popup(&mut self, kind: PopKind, at: Option<(f32, f32)>, now: f64) {
        if self.pop.as_ref().map(|p| p.kind == kind).unwrap_or(false) && at.is_none() {
            self.close_popup(now);
            return;
        }
        self.close_popup(now);
        self.pop = Some(Popup::new(kind, at, now));
        self.tip_vis.out(0.0, now, 0.1);
    }

    fn pop_button(&self) -> Id {
        match self.pop.as_ref().map(|p| (p.kind, p.at.is_some())) {
            Some((PopKind::Fit, _)) => Id::FitBtn,
            Some((PopKind::Av, _)) => Id::AvBtn,
            Some((PopKind::More, _)) => Id::MoreBtn,
            Some((PopKind::List, _)) => Id::ListBtn,
            Some((PopKind::File, false)) => Id::TitleTab,
            _ => Id::None,
        }
    }

    pub fn open_sheet(&mut self, tab: u8, now: f64) {
        self.close_popup(now);
        self.close_drawer(now);
        if !self.sheet_open {
            self.sheet_open = true;
            self.sheet_tw.out(1.0, now, 0.28);
            self.sheet_scroll = 0.0;
            self.sheet_scroll_tw.snap(0.0);
            self.tab_tw.snap(tab as f32);
            self.sheet_tab = tab;
            self.tab_at = now;
        } else if self.sheet_tab != tab {
            self.set_sheet_tab(tab, now);
        }
        self.focus = None;
    }

    pub fn close_sheet(&mut self, now: f64) {
        if self.sheet_open {
            self.sheet_open = false;
            self.sheet_tw.out(0.0, now, 0.2);
            self.focus = None;
        }
    }

    fn set_sheet_tab(&mut self, tab: u8, now: f64) {
        if self.sheet_tab != tab {
            self.sheet_tab = tab;
            self.tab_tw.out(tab as f32, now, 0.25);
            self.tab_at = now;
            self.sheet_scroll = 0.0;
            self.sheet_scroll_tw.out(0.0, now, 0.2);
        }
    }

    fn scroll_sheet(&mut self, dy: f32, now: f64) {
        let Some((r, _, _)) = self.sheet_geom else { return };
        let max = (self.sheet_content_h - r.h).max(0.0);
        self.sheet_scroll = (self.sheet_scroll + dy).clamp(0.0, max);
        self.sheet_scroll_tw.out(self.sheet_scroll, now, 0.18);
        self.scroll_shown = now;
    }

    // ------------------------------------------------------------ activation

    fn update_settings(&self, data: &UiData, f: impl FnOnce(&mut Settings), out: &mut Vec<Command>) {
        let mut s = data.settings.clone();
        f(&mut s);
        out.push(Command::UpdateSettings { settings: s });
    }

    fn activate(&mut self, id: Id, st: &PlayerState, data: &UiData, now: f64, out: &mut Vec<Command>) {
        if self.activate_update(id, data, now, out) || self.activate_list(id, st, data, now, out) {
            return;
        }
        match id {
            Id::ListBtn => self.toggle_drawer(now),
            Id::DrawerClose => self.close_drawer(now),
            Id::TitleTab => self.toggle_popup(PopKind::File, None, now),
            Id::Pin => self.toggle_pin(st, now, out),
            Id::Gear => {
                if self.sheet_open {
                    self.close_sheet(now)
                } else {
                    self.open_sheet(0, now)
                }
            }
            Id::Min => out.push(Command::WindowMinimize),
            Id::Max => out.push(Command::WindowToggleMaximize),
            Id::Close => out.push(Command::WindowClose),
            Id::Prev => {
                if st.position > 3.0 || !st.has_prev {
                    out.push(Command::SeekAbs {
                        seconds: 0.0,
                        mode: SeekMode::Exact,
                    });
                    self.glide_to(0.0, st, now);
                } else {
                    out.push(Command::Prev);
                }
            }
            Id::Play => self.toggle_pause(st, now, out),
            Id::Next => out.push(Command::Next),
            Id::VolIcon => out.push(Command::ToggleMute),
            Id::Time => self.time_remaining = !self.time_remaining,
            Id::AvBtn => self.toggle_popup(PopKind::Av, None, now),
            Id::SpeedBtn => self.speed_on = !self.speed_on,
            Id::FitBtn => self.toggle_popup(PopKind::Fit, None, now),
            Id::MoreBtn => self.toggle_popup(PopKind::More, None, now),
            Id::ModeBtn => self.next_mode(st, now, out),
            Id::FullBtn => out.push(Command::ToggleFullscreen),
            Id::Orb => out.push(Command::OpenDialog),
            Id::Recent(i) => {
                if let Some(r) = data.recents.get(i as usize) {
                    out.push(Command::OpenFile { path: r.path.clone() });
                }
            }
            Id::RecentX(i) => {
                if let Some(r) = data.recents.get(i as usize) {
                    let y = self.recent_y.get(&r.path).map(|t| t.at(now)).unwrap_or(0.0);
                    self.ghost = Some((r.clone(), y, now));
                    out.push(Command::RemoveRecent { path: r.path.clone() });
                }
            }
            Id::Row(..) | Id::DelayMinus | Id::DelayPlus | Id::DelayReset | Id::MoreBack => {
                self.activate_row(id, st, data, now, out)
            }
            Id::FitReset => {
                if st.has_custom_video_scale() {
                    out.push(Command::SetVideoTransform {
                        zoom: 1.0,
                        scale_x: 1.0,
                        scale_y: 1.0,
                    });
                }
            }
            Id::FitVal(i) => {
                self.set_fit_axis(i, 1.0, st, out);
            }
            Id::ResumeStart => {
                out.push(Command::SeekAbs {
                    seconds: 0.0,
                    mode: SeekMode::Exact,
                });
                self.glide_to(0.0, st, now);
                self.resume_done = true;
                self.resume_at = Some(now - 5.75);
            }
            Id::UpNext => {
                self.upnext_fired = data.open_serial;
                self.upnext_at = None;
                self.upnext_tw.out(0.0, now, 0.2);
                out.push(Command::Next);
            }
            Id::UpNextCancel => {
                self.upnext_cancel = data.open_serial;
                self.upnext_at = None;
                self.upnext_tw.out(0.0, now, 0.25);
            }
            Id::Replay => {
                out.push(Command::SeekAbs {
                    seconds: 0.0,
                    mode: SeekMode::Exact,
                });
                out.push(Command::SetPaused { paused: false });
            }
            Id::CardPrimary => {
                if data.engine_missing && !st.has_media() {
                    self.retry_at = Some(now);
                    out.push(Command::RetryEngine);
                } else {
                    out.push(Command::OpenDialog);
                }
            }
            Id::CardSecondary => {
                if data.engine_missing && !st.has_media() {
                    out.push(Command::OpenAppFolder);
                } else if st.has_next {
                    out.push(Command::Next);
                }
            }
            Id::SheetDim | Id::SheetClose => self.close_sheet(now),
            Id::SheetTab(t) => self.set_sheet_tab(t, now),
            Id::Chip(i) => {
                let tid = theme::THEME_IDS[(i as usize).min(6)].to_string();
                if tid != self.effective_theme(data) {
                    self.pending_theme = Some(tid.clone());
                    out.push(Command::SetTheme { theme_id: tid });
                }
            }
            Id::Switch(i) => self.update_settings(
                data,
                |s| match i {
                    0 => s.remember_position = !s.remember_position,
                    1 => s.auto_next = !s.auto_next,
                    2 => s.fit_window_to_video = !s.fit_window_to_video,
                    4 => s.suggest_online_subs = !s.suggest_online_subs,
                    5 => s.ambient_bars = !s.ambient_bars,
                    _ => s.hardware_decode = !s.hardware_decode,
                },
                out,
            ),
            Id::Swatch(row, i) => {
                self.show_sub_sample(now);
                let i = i as usize;
                self.update_settings(
                    data,
                    |s| {
                        if row == 0 {
                            s.subtitle_color = subs::COLORS[i.min(5)].into();
                        } else {
                            s.subtitle_back = subs::BACKS[i.min(5)].into();
                        }
                    },
                    out,
                )
            }
            Id::Seg(0, i) => {
                self.show_sub_sample(now);
                self.update_settings(data, |s| s.subtitle_size = SUB_SIZES[(i as usize).min(3)], out)
            }
            _ => {}
        }
    }

    fn toggle_pin(&mut self, st: &PlayerState, now: f64, out: &mut Vec<Command>) {
        out.push(Command::ToggleAlwaysOnTop);
        let on = !st.always_on_top;
        self.show_pill(
            if on { "Always on top" } else { "Always on top off" },
            Some(if on { gfx::ic::PINNED } else { gfx::ic::PIN }),
            None,
            false,
            now,
        );
    }

    fn next_mode(&mut self, st: &PlayerState, now: f64, out: &mut Vec<Command>) {
        let mode = st.play_mode.next();
        out.push(Command::SetPlayMode { mode });
        self.show_pill(mode.label(), Some(music::mode_icon(mode)), None, false, now);
    }

    fn glide_to(&mut self, secs: f64, st: &PlayerState, now: f64) {
        if st.duration > 0.0 {
            let from = self.shown_pos(st, now);
            self.glide = Some((from, secs, now));
            self.pending_seek = Some((secs, now));
        }
    }

    /// Position the seek thumb shows (drag, glide after a click, pending seek, or the engine's).
    pub fn shown_pos(&self, st: &PlayerState, now: f64) -> f64 {
        if self.seek_drag {
            return self.drag_frac * st.duration;
        }
        if let Some((from, to, t0)) = self.glide {
            let t = ((now - t0) / 0.15).clamp(0.0, 1.0) as f32;
            if t < 1.0 {
                return from + (to - from) * anim::ease(Ease::Out, t) as f64;
            }
        }
        if let Some((target, _)) = self.pending_seek {
            return target;
        }
        if st.music {
            return self.mus.pos.at(now);
        }
        st.position
    }

    // ------------------------------------------------------------ seek / volume

    fn seek_frac(&self, x: f32) -> f64 {
        match self.seek_geom {
            Some((x0, x1, _)) if x1 > x0 => (((x - x0) / (x1 - x0)) as f64).clamp(0.0, 1.0),
            _ => 0.0,
        }
    }

    fn scrub(&mut self, x: f32, st: &PlayerState, now: f64, out: &mut Vec<Command>, last: bool) {
        if st.duration <= 0.0 {
            return;
        }
        self.drag_frac = self.seek_frac(x);
        let secs = self.drag_frac * st.duration;
        if last {
            out.push(Command::SeekAbs {
                seconds: secs,
                mode: SeekMode::Exact,
            });
            self.pending_seek = Some((secs, now));
        } else if now - self.last_scrub > 0.05 {
            self.last_scrub = now;
            out.push(Command::SeekAbs {
                seconds: secs,
                mode: SeekMode::Keyframe,
            });
        }
    }

    fn vol_from_x(&mut self, x: f32, muted: bool, out: &mut Vec<Command>) {
        let Some((x0, x1)) = self.vol_geom else { return };
        if x1 <= x0 {
            return;
        }
        let f = ((x - x0) / (x1 - x0)).clamp(0.0, 1.0);
        let mut v = (f * 200.0).round();
        // Soft stop at 100%.
        if (v - 100.0).abs() <= 5.0 {
            v = 100.0;
        }
        self.vol_disp.snap(v);
        out.push(Command::SetVolume { volume: v as f64 });
        if v > 0.0 && muted {
            out.push(Command::SetMuted { muted: false });
        }
    }

    // ------------------------------------------------------------ input

    fn mouse_move(&mut self, x: f32, y: f32, st: &PlayerState, data: &UiData, now: f64, out: &mut Vec<Command>) {
        let moved = (x - self.mx).abs() > 0.5 || (y - self.my).abs() > 0.5 || !self.pointer_in;
        self.mx = x;
        self.my = y;
        self.pointer_in = true;
        if moved {
            self.last_act = now;
        }
        if self.seek_drag {
            if !self.seek_drag_moved {
                if (x - self.seek_drag_x0).abs() > 4.0 {
                    self.seek_drag_moved = true;
                    if self.drag_was_playing {
                        out.push(Command::SetPaused { paused: true });
                    }
                    self.last_scrub = 0.0;
                    self.scrub(x, st, now, out, false);
                }
            } else {
                self.scrub(x, st, now, out, false);
            }
        }
        if self.vol_drag {
            self.vol_from_x(x, st.muted, out);
        }
        if self.speed_drag {
            self.speed_from_x(x, st, out);
        }
        if let Some(i) = self.slider_drag {
            self.slide_to(i, x, data, now, out);
        }
        self.fit_move(x, y, st, out);
        if let Some((sy, off)) = self.scroll_drag {
            if let Some((r, _, _)) = self.sheet_geom {
                let max = (self.sheet_content_h - r.h).max(1.0);
                let track = r.h;
                let thumb = (r.h / self.sheet_content_h.max(1.0) * track).max(28.0);
                let f = (y - sy - off) / (track - thumb).max(1.0);
                self.sheet_scroll = (f * max).clamp(0.0, max);
                self.sheet_scroll_tw.snap(self.sheet_scroll);
                self.scroll_shown = now;
            }
        }
        if let Some((px, py)) = self.press_video {
            if ((x - px).powi(2) + (y - py).powi(2)).sqrt() > 4.0 {
                self.press_video = None;
                self.release(now);
                if !st.fullscreen || py < 36.0 {
                    out.push(Command::WindowStartDrag);
                }
            }
        }
        if self.pl_drag.is_some() {
            self.list_move(y, data, now);
        }
        let holding = self.pl_drag.as_ref().map(|d| d.active).unwrap_or(false);
        let id = match (self.slider_drag, &self.fit_pull) {
            (Some(i), _) => Id::Slider(i),
            (_, Some(d)) => Id::FitGrab(d.axis),
            (None, None) if holding => Id::DrawerBg,
            (None, None) => self.hit_id(x, y),
        };
        self.set_hover(id, now);
        self.seek_hover = id == Id::Seek || self.seek_drag;
        self.seek_grow.out(if self.seek_hover { 1.0 } else { 0.0 }, now, 0.18);
        self.seek_tip_a.out(if self.seek_hover && st.duration > 0.0 { 1.0 } else { 0.0 }, now, 0.15);
        let on_vol = matches!(id, Id::VolIcon | Id::VolSlider);
        if on_vol != self.vol_hover {
            self.vol_hover = on_vol;
            if !on_vol {
                self.vol_left_at = now;
            }
        }
        self.vol_knob.out(if matches!(id, Id::VolSlider) || self.vol_drag { 1.0 } else { 0.0 }, now, 0.15);
        self.hover_speed(id, now);
        // Popup rows: the highlight follows the pointer and glides.
        if let Some(pop) = &mut self.pop {
            if id.fit_axis().is_some() || id == Id::FitReset {
                pop.hl_a.out(0.0, now, 0.12);
            } else if let Some(i) = self.pop_rows.iter().position(|(rid, _)| *rid == id) {
                let r = self.pop_rows[i].1;
                pop.set_hl(i, r, now);
            } else if !id.is_popup() {
                pop.hl_a.out(0.0, now, 0.12);
            }
        }
        self.update_tip(id, st, data, now);
    }

    fn update_tip(&mut self, id: Id, st: &PlayerState, data: &UiData, now: f64) {
        if id != self.tip_block {
            self.tip_block = Id::None;
        }
        let tip = if (self.pop.is_some() && !matches!(id, Id::SubFile | Id::AudioFile | Id::FitVal(_) | Id::FitReset)) || self.upd_open || self.seek_drag || self.vol_drag || self.speed_drag || self.fit_pull.is_some() || id == self.tip_block {
            None
        } else {
            self.tip_for(id, st, data)
        };
        match tip {
            Some((text, key, below)) => {
                let r = self.hit_rect(id).unwrap_or_default();
                let recently = self.tip_vis.target() > 0.5 || now - self.tip_left_at < 0.35;
                if self.tip_id != id {
                    self.tip_id = id;
                    self.tip_since = if recently { now - 1.0 } else { now };
                    let glide = recently && self.tip_vis.at(now) > 0.05;
                    self.tip_text = text;
                    self.tip_key = key;
                    self.tip_below = below;
                    self.tip_anchor = r;
                    if glide {
                        self.tip_x.out(r.cx(), now, 0.18);
                        self.tip_y.out(if below { r.b() } else { r.y }, now, 0.18);
                    } else {
                        self.tip_x.snap(r.cx());
                        self.tip_y.snap(if below { r.b() } else { r.y });
                    }
                } else {
                    self.tip_text = text;
                    self.tip_key = key;
                }
            }
            None => {
                if self.tip_id != Id::None {
                    if self.tip_vis.target() > 0.5 {
                        self.tip_left_at = now;
                    }
                    self.tip_id = Id::None;
                    self.tip_vis.out(0.0, now, 0.12);
                }
            }
        }
    }

    fn tip_for(&self, id: Id, st: &PlayerState, data: &UiData) -> Option<(String, String, bool)> {
        let s = |a: &str, k: &str| Some((a.to_string(), k.to_string(), false));
        let below = |a: &str, k: &str| Some((a.to_string(), k.to_string(), true));
        match id {
            Id::Prev => {
                if st.position > 3.0 || !st.has_prev {
                    s("Restart", "Home")
                } else {
                    match data.prev_title {
                        Some(t) => Some((format!("Previous: {}", t), "P".into(), false)),
                        None => s("Previous file", "P"),
                    }
                }
            }
            Id::Play => {
                if st.paused || st.eof_reached {
                    s("Play", "Space")
                } else {
                    s("Pause", "Space")
                }
            }
            Id::Next => match data.next_title {
                Some(t) => Some((format!("Next: {}", t), "N".into(), false)),
                None => s("Next file", "N"),
            },
            Id::VolIcon => {
                if st.muted {
                    s("Unmute", "M")
                } else {
                    s("Mute", "M")
                }
            }
            Id::Time => s(if self.time_remaining { "Show elapsed time" } else { "Show time left" }, ""),
            Id::AvBtn => s("Audio and subtitles", "C"),
            Id::SubFile => s("Subtitle file from this PC", ""),
            Id::AudioFile => s("Sound file from this PC", ""),
            Id::ListBtn => s("Playlist", ""),
            Id::SpeedBtn => s("Speed", "[  ]"),
            Id::ModeBtn => s(st.play_mode.label(), "R"),
            Id::FitBtn => s("Picture size", ""),
            Id::FitVal(a) if ([st.video_zoom, st.video_scale_x, st.video_scale_y][a.min(2) as usize] - 1.0).abs() >= 0.005 => s("Reset to 100%", ""),
            Id::FitReset => s("Reset all", ""),
            Id::MoreBtn => s("More", ""),
            Id::FullBtn => {
                if st.fullscreen {
                    s("Exit full screen", "Enter")
                } else {
                    s("Full screen", "Enter")
                }
            }
            Id::Pin => {
                if st.always_on_top {
                    below("Always on top: on", "T")
                } else {
                    below("Always on top", "T")
                }
            }
            Id::UpdBtn => Some((updates::button_tip(data.update), String::new(), true)),
            Id::Gear => below("Settings", "Ctrl+,"),
            Id::Min => below("Minimize", ""),
            Id::Max => below(if st.fullscreen { "Exit full screen" } else { "Full screen" }, "Enter"),
            Id::Close => below("Close", ""),
            Id::DrawerClose => below("Hide playlist", ""),
            Id::TitleTab => st.path.as_ref().map(|p| (p.clone(), String::new(), true)),
            Id::RecentX(_) => s("Remove from the list", ""),
            _ => None,
        }
    }

    fn mouse_leave(&mut self, st: &PlayerState, now: f64) {
        self.pointer_in = false;
        self.set_hover(Id::None, now);
        self.seek_hover = false;
        self.seek_grow.out(0.0, now, 0.18);
        self.seek_tip_a.out(0.0, now, 0.15);
        if self.vol_hover {
            self.vol_hover = false;
            self.vol_left_at = now;
        }
        self.hover_speed(Id::None, now);
        if self.tip_id != Id::None {
            self.tip_id = Id::None;
            self.tip_vis.out(0.0, now, 0.12);
        }
        if let Some(p) = &mut self.pop {
            p.hl_a.out(0.0, now, 0.12);
        }
        // Controls hide 0.6 s after the pointer leaves a playing window.
        if st.is_playing() && !self.seek_drag && !self.vol_drag && !self.speed_drag && self.fit_pull.is_none() {
            self.last_act = self.last_act.min(now - 2.5 + 0.6);
        }
    }

    fn mouse_down(&mut self, x: f32, y: f32, button: MouseButton, st: &PlayerState, data: &UiData, now: f64, out: &mut Vec<Command>) {
        self.focus_vis = false;
        self.focus_a.out(0.0, now, 0.12);
        self.last_act = now;
        let id = self.hit_id(x, y);
        // A press hides the tooltip until the pointer moves to another control.
        if self.tip_id != Id::None {
            self.tip_id = Id::None;
            self.tip_vis.out(0.0, now, 0.1);
        }
        self.tip_block = id;
        // A click elsewhere closes the speed slider; on the picture it does nothing more.
        if self.speed_on && !matches!(id, Id::SpeedBtn | Id::SpeedSlider) {
            self.speed_on = false;
            if id == Id::None && button == MouseButton::Left {
                self.swallow = true;
                return;
            }
        }
        if button == MouseButton::Right {
            self.close_popup(now);
            if id == Id::None && st.has_media() && !self.sheet_open {
                self.pop = Some(Popup::new(PopKind::File, Some((x, y)), now));
            }
            return;
        }
        if button != MouseButton::Left {
            return;
        }
        // A click outside an open popup only closes it (its own button toggles it shut).
        // Another button of the bar opens its own popup at once.
        let own = match self.pop.as_ref().map(|p| p.kind) {
            Some(PopKind::Av) => Id::AvBtn,
            Some(PopKind::Fit) => Id::FitBtn,
            Some(PopKind::List) => Id::ListBtn,
            Some(PopKind::More) => Id::MoreBtn,
            _ => Id::None,
        };
        let switch = own != id
            && matches!(
                id,
                Id::AvBtn
                    | Id::SpeedBtn
                    | Id::SpeedSlider
                    | Id::FitBtn
                    | Id::ListBtn
                    | Id::MoreBtn
                    | Id::Gear
                    | Id::Pin
                    | Id::TitleTab
                    | Id::Min
                    | Id::Max
                    | Id::Close
            );
        if self.pop.is_some() && !id.is_popup() && !switch {
            self.close_popup(now);
            self.swallow = true;
            return;
        }
        // The update card closes on outside clicks, while top-bar / control buttons still act on the first click.
        if self.upd_open && !matches!(id, Id::UpdBtn | Id::UpdGo | Id::UpdLater | Id::CardBg) {
            self.close_popup(now);
            if !switch {
                self.swallow = true;
                return;
            }
        }
        self.press(id, now);
        match id {
            Id::Row(G_LIST, i) => self.list_press(i as usize, y, data, now),
            Id::Seek => {
                if st.duration > 0.0 {
                    self.seek_drag = true;
                    self.seek_drag_x0 = x;
                    self.seek_drag_moved = false;
                    self.glide = None;
                    self.drag_was_playing = st.is_playing();
                    self.drag_frac = self.seek_frac(x);
                    let secs = self.drag_frac * st.duration;
                    self.last_scrub = now;
                    out.push(Command::SeekAbs {
                        seconds: secs,
                        mode: SeekMode::Exact,
                    });
                    self.pending_seek = Some((secs, now));
                    self.seek_tip_a.out(1.0, now, 0.15);
                }
            }
            Id::VolSlider => {
                self.vol_drag = true;
                self.vol_knob.out(1.0, now, 0.15);
                self.vol_from_x(x, st.muted, out);
            }
            Id::SpeedSlider | Id::SpeedRow => {
                self.speed_drag = true;
                self.speed_knob.out(1.0, now, 0.15);
                self.speed_from_x(x, st, out);
            }
            Id::Slider(i) => {
                self.slider_drag = Some(i);
                self.slide_to(i, x, data, now, out);
            }
            Id::FitGrab(a) => self.fit_press(a, x, y, st),
            Id::FitStep(a, up) => self.fit_hold(a, up, st, now, out),
            Id::SheetScroll => {
                if let Some((r, _, _)) = self.sheet_geom {
                    let track = r.h;
                    let thumb = (r.h / self.sheet_content_h.max(1.0) * track).max(28.0);
                    let max = (self.sheet_content_h - r.h).max(1.0);
                    let ty = r.y + (self.sheet_scroll / max) * (track - thumb);
                    let off = if y >= ty && y <= ty + thumb { y - ty } else { thumb * 0.5 };
                    self.scroll_drag = Some((r.y, off));
                    self.mouse_move(x, y, st, data, now, out);
                }
            }
            Id::None => {
                if st.has_media() {
                    self.press_video = Some((x, y));
                } else if !self.sheet_open && (!st.fullscreen || y < 36.0) {
                    // Start screen background moves the window; top strip in full screen tears off to windowed mode.
                    self.press_video = Some((x, y));
                }
            }
            Id::TabBg if st.fullscreen && y < 36.0 => {
                self.press_video = Some((x, y));
            }
            _ => {}
        }
    }

    fn mouse_up(&mut self, x: f32, y: f32, button: MouseButton, st: &PlayerState, data: &UiData, now: f64, out: &mut Vec<Command>) {
        if button != MouseButton::Left {
            return;
        }
        if self.swallow {
            self.swallow = false;
            self.release(now);
            return;
        }
        if self.seek_drag {
            self.seek_drag = false;
            if self.seek_drag_moved {
                self.seek_drag_moved = false;
                self.scrub(x, st, now, out, true);
                if self.drag_was_playing {
                    out.push(Command::SetPaused { paused: false });
                }
            }
            self.release(now);
            let still = self.hit_id(x, y) == Id::Seek;
            self.seek_hover = still;
            self.seek_grow.out(if still { 1.0 } else { 0.0 }, now, 0.18);
            self.seek_tip_a.out(if still { 1.0 } else { 0.0 }, now, 0.15);
            return;
        }
        if self.vol_drag {
            self.vol_drag = false;
            self.vol_left_at = now;
            self.vol_knob.out(if self.hit_id(x, y) == Id::VolSlider { 1.0 } else { 0.0 }, now, 0.15);
            self.release(now);
            return;
        }
        if self.speed_drag {
            self.speed_drag = false;
            self.release(now);
            self.hover_speed(self.hit_id(x, y), now);
            return;
        }
        if self.scroll_drag.take().is_some() || self.slider_drag.take().is_some() || self.fit_pull.take().is_some() || self.fit_held.take().is_some() {
            self.release(now);
            return;
        }
        if self.list_drop(now, out) {
            return;
        }
        if let Some((_, py)) = self.press_video.take() {
            self.release(now);
            if st.has_media() && !self.sheet_open && (!st.fullscreen || py >= 36.0) {
                self.toggle_pause(st, now, out);
            }
            return;
        }
        let id = self.hit_id(x, y);
        let pressed = self.pressed;
        self.release(now);
        if id == pressed && !matches!(id, Id::None | Id::DrawerBg | Id::BarBg | Id::TabBg | Id::PopupBg | Id::SheetBg | Id::CardBg | Id::RecentsCard | Id::ResumePill) {
            self.activate(id, st, data, now, out);
        }
    }

    fn double_click(&mut self, x: f32, y: f32, button: MouseButton, st: &PlayerState, data: &UiData, now: f64, out: &mut Vec<Command>) {
        if button != MouseButton::Left {
            return;
        }
        let id = self.hit_id(x, y);
        if let Id::FitGrab(a) | Id::FitPad(a) = id {
            self.fit_pull = None;
            self.set_fit_axis(a, 1.0, st, out);
            return;
        }
        if (id == Id::None || (id == Id::TabBg && st.fullscreen && y < 36.0))
            && !self.sheet_open
            && (st.has_media() || (st.fullscreen && y < 36.0))
        {
            self.press_video = None;
            // The first click did play / pause already. Only the strip at the top of full screen leaves it.
            if st.fullscreen && y < 36.0 {
                out.push(Command::ToggleFullscreen);
            }
            return;
        }
        // Elsewhere a double-click is just a second click.
        self.mouse_down(x, y, button, st, data, now, out);
    }

    fn wheel(&mut self, x: f32, y: f32, delta: f32, mods: Modifiers, st: &PlayerState, data: &UiData, now: f64, out: &mut Vec<Command>) {
        let id = self.hit_id(x, y);
        // Ctrl+wheel changes the size of the picture (a pinch comes this way only when the fingers cannot be read).
        if mods.ctrl && st.has_media() && !st.music && !self.sheet_open {
            self.zoom_wheel(0, delta, st, data, now);
            return;
        }
        if self.sheet_open {
            if let Some((r, _, _)) = self.sheet_geom {
                let sr = R::new(r.x - 20.0, r.y - 60.0, r.w + 40.0, r.h + 80.0);
                if sr.contains(x, y) || id.is_sheet() {
                    self.scroll_sheet(-delta * 48.0, now);
                    return;
                }
            }
        }
        if let Some(pop) = &mut self.pop {
            if id.is_popup() {
                if let Some(a) = id.fit_axis() {
                    self.zoom_wheel(a, delta, st, data, now);
                    return;
                }
                if id == Id::SpeedRow {
                    self.speed_wheel(delta, st, out);
                    return;
                }
                // A list of results takes the wheel until it is at its end.
                if self.hit_lists.values_mut().any(|l| l.wheel(x, y, -delta * lists::HIT_H, now)) {
                    return;
                }
                pop.scroll -= delta * 36.0;
                // Clamped while drawing (content height is known there).
                pop.scroll_tw.out(pop.scroll, now, 0.16);
                return;
            }
        }
        if id.is_drawer() {
            if let Some(d) = &mut self.drawer {
                d.scroll -= delta * 60.0;
                d.scroll_tw.out(d.scroll, now, 0.18);
            }
            return;
        }
        if !st.has_media() {
            return;
        }
        self.wheel_acc += delta;
        let steps = self.wheel_acc.trunc();
        if steps == 0.0 {
            return;
        }
        self.wheel_acc -= steps;
        if matches!(id, Id::SpeedBtn | Id::SpeedSlider) {
            self.step_speed(SPEED_STEP * steps as f64, st, out);
            return;
        }
        if id == Id::Seek {
            let secs = 5.0 * steps as f64;
            out.push(Command::SeekRel {
                seconds: secs,
                mode: SeekMode::Exact,
            });
            if st.duration > 0.0 {
                let to = (self.shown_pos(st, now) + secs).clamp(0.0, st.duration);
                self.glide_to(to, st, now);
            }
            self.wake_bar(now);
            return;
        }
        let delta_v = 5.0 * steps as f64;
        let base = if st.muted { 0.0 } else { st.volume };
        let v = clamp_volume(base + delta_v);
        out.push(Command::SetVolume { volume: v });
        if st.muted && v > 0.0 {
            out.push(Command::SetMuted { muted: false });
        }
        if !matches!(id, Id::VolIcon | Id::VolSlider) {
            self.vol_pill(v, false, now);
        } else {
            self.vol_disp.out(v as f32, now, 0.12);
        }
    }

    fn key(&mut self, vk: u16, scan: u16, mods: Modifiers, repeat: bool, st: &PlayerState, data: &UiData, now: f64, out: &mut Vec<Command>) {
        if mods.alt {
            return;
        }
        let Some(k) = key_from_win32(vk, scan) else { return };

        if k == KeyCode::Escape && self.pl_drag.as_ref().map(|d| d.active).unwrap_or(false) {
            self.pl_drag = None;
            return;
        }
        // Ctrl+Up / Ctrl+Down carries the playlist entry under the pointer.
        if let (true, KeyCode::Up | KeyCode::Down, Id::Row(G_LIST, i)) = (mods.ctrl, k, self.hover) {
            let i = i as usize;
            let to = if k == KeyCode::Up { i.checked_sub(1) } else { Some(i + 1).filter(|t| *t < data.playlist.len()) };
            if let Some(to) = to {
                self.set_hover(Id::Row(G_LIST, to as u16), now);
                out.push(Command::PlaylistMove { from: i, to });
            }
            return;
        }
        if k == KeyCode::Escape && self.speed_on && self.pop.is_none() && !self.sheet_open {
            self.speed_on = false;
            return;
        }
        if k == KeyCode::Escape && self.upd_open {
            self.close_popup(now);
            return;
        }
        // Popups and the sheet take arrows / Enter / Esc / Tab first.
        if self.pop.is_some() && self.popup_key(k, mods, st, data, now, out) {
            return;
        }
        if self.sheet_open {
            match k {
                KeyCode::Escape => {
                    self.close_sheet(now);
                    return;
                }
                KeyCode::Tab | KeyCode::Up | KeyCode::Down if !mods.ctrl => {
                    let back = (k == KeyCode::Tab && mods.shift) || k == KeyCode::Up;
                    self.move_focus(back, true, now);
                    return;
                }
                KeyCode::Left | KeyCode::Right if self.focus_vis && matches!(self.focus, Some(Id::Slider(_))) => {
                    if let Some(Id::Slider(i)) = self.focus {
                        self.step_slider(i, if k == KeyCode::Left { -1.0 } else { 1.0 }, data, now, out);
                    }
                    return;
                }
                KeyCode::Left | KeyCode::Right if self.focus_vis && matches!(self.focus, Some(Id::Chip(_) | Id::Seg(..) | Id::Swatch(..) | Id::SheetTab(_))) => {
                    self.move_focus(k == KeyCode::Left, true, now);
                    return;
                }
                KeyCode::Enter if self.focus_vis && self.focus.is_some() => {
                    if let Some(f) = self.focus {
                        self.flash_press(f, now);
                        self.activate(f, st, data, now, out);
                    }
                    return;
                }
                _ => {}
            }
        }
        if k == KeyCode::Tab && !mods.ctrl {
            self.move_focus(mods.shift, false, now);
            return;
        }
        if k == KeyCode::Enter && mods == Modifiers::NONE {
            if let (true, Some(f)) = (self.focus_vis, self.focus) {
                if self.hits.iter().any(|h| h.id == f) {
                    self.flash_press(f, now);
                    self.activate(f, st, data, now, out);
                    return;
                }
            }
        }
        if k == KeyCode::Escape {
            if self.upnext_at.is_some() {
                self.activate(Id::UpNextCancel, st, data, now, out);
                return;
            }
            if self.focus_vis {
                self.focus_vis = false;
                self.focus_a.out(0.0, now, 0.12);
                if !st.fullscreen {
                    return;
                }
            }
            if self.drawer_open() {
                self.close_drawer(now);
                return;
            }
        }
        match data.keymap.resolve_action(k, mods, st) {
            Some(KeyAction::Command(c)) => self.key_command(c, repeat, st, data, now, out),
            Some(KeyAction::Ui(a)) => match a {
                UiAction::SeekPercent(p) => {
                    if let Some(c) = seek_percent_command(p, st) {
                        if let Command::SeekAbs { seconds, .. } = c {
                            self.glide_to(seconds, st, now);
                        }
                        out.push(c);
                        self.keep_bar(now);
                    }
                }
                UiAction::OpenSettings => {
                    if !repeat {
                        if self.sheet_open && self.sheet_tab == 0 {
                            self.close_sheet(now)
                        } else {
                            self.open_sheet(0, now)
                        }
                    }
                }
                UiAction::ShowShortcuts => {
                    if !repeat {
                        if self.sheet_open && self.sheet_tab == 1 {
                            self.close_sheet(now)
                        } else {
                            self.open_sheet(1, now)
                        }
                    }
                }
                UiAction::NextPlayMode => {
                    if st.music && !repeat {
                        self.flash_press(Id::ModeBtn, now);
                        self.next_mode(st, now, out);
                    }
                }
            },
            None => {}
        }
    }

    fn flash_press(&mut self, id: Id, now: f64) {
        let h = self.hov(id);
        h.p.snap(1.0);
        h.p.to(0.0, now, 0.32, Ease::Spring);
    }

    fn key_command(&mut self, c: Command, repeat: bool, st: &PlayerState, data: &UiData, now: f64, out: &mut Vec<Command>) {
        let media = st.has_media();
        let toggle = matches!(
            c,
            Command::TogglePause
                | Command::ToggleFullscreen
                | Command::ToggleMute
                | Command::ToggleAlwaysOnTop
                | Command::CycleSub
                | Command::CycleAudio
                | Command::OpenDialog
                | Command::CloseVideo
                | Command::Next
                | Command::Prev
                | Command::ResetSpeed
                | Command::SetFullscreen { .. }
        );
        if repeat && toggle {
            return;
        }
        let needs_media = matches!(
            c,
            Command::TogglePause
                | Command::SeekRel { .. }
                | Command::SeekAbs { .. }
                | Command::FrameStep { .. }
                | Command::CycleSub
                | Command::CycleAudio
                | Command::AdjustSubDelay { .. }
                | Command::Next
                | Command::Prev
                | Command::CloseVideo
                | Command::AdjustSpeed { .. }
                | Command::ResetSpeed
        );
        if needs_media && !media {
            return;
        }
        match &c {
            Command::TogglePause => {
                self.toggle_pause(st, now, out);
                return;
            }
            Command::SeekRel { seconds, .. } => {
                self.skip_pill(*seconds, now);
                if st.duration > 0.0 {
                    let to = (self.shown_pos(st, now) + seconds).clamp(0.0, st.duration);
                    self.glide_to(to, st, now);
                }
                self.keep_bar(now);
            }
            Command::SeekAbs { seconds, .. } => {
                self.glide_to(*seconds, st, now);
                self.keep_bar(now);
            }
            Command::AdjustVolume { delta } => {
                let base = if st.muted { 0.0 } else { st.volume };
                let v = clamp_volume(base + delta);
                out.push(Command::SetVolume { volume: v });
                if st.muted && v > 0.0 {
                    out.push(Command::SetMuted { muted: false });
                }
                self.vol_pill(v, false, now);
                return;
            }
            Command::ToggleMute => {
                self.vol_pill(st.volume, !st.muted, now);
            }
            Command::AdjustSpeed { delta } => {
                let v = clamp_speed(st.speed + delta);
                self.show_pill(&format!("Speed {}", fmt_speed(v)), Some(gfx::ic::SPEED), None, false, now);
            }
            Command::ResetSpeed => {
                self.show_pill("Speed 1\u{00D7}", Some(gfx::ic::SPEED), None, false, now);
            }
            Command::CycleSub => {
                let name = if st.music { "Lyrics" } else { "Subtitles" };
                if st.subtitle_tracks.is_empty() {
                    self.show_pill(if st.music { "No lyrics" } else { "No subtitles" }, Some(gfx::ic::SUBS), None, false, now);
                    return;
                }
                let next = st.next_subtitle_cycle_target();
                let text = match next.and_then(|id| st.subtitle_tracks.iter().find(|t| t.id == id)) {
                    Some(_) if st.music && st.subtitle_tracks.len() == 1 => "Lyrics on".to_string(),
                    Some(t) => format!("{}: {}", name, track_label(&t.title, t.lang.as_deref(), t.id)),
                    None => format!("{} off", name),
                };
                self.show_pill(&text, Some(gfx::ic::SUBS), None, false, now);
            }
            Command::CycleAudio => {
                if st.audio_tracks.len() <= 1 {
                    self.show_pill("Only one audio track", Some(gfx::ic::VOL3), None, false, now);
                    return;
                }
                if let Some(t) = st.next_audio_cycle_target().and_then(|id| st.audio_tracks.iter().find(|t| t.id == id)) {
                    self.show_pill(
                        &format!("Audio: {}", track_label(&t.title, t.lang.as_deref(), t.id)),
                        Some(gfx::ic::VOL3),
                        None,
                        false,
                        now,
                    );
                }
            }
            Command::AdjustSubDelay { delta } => {
                let v = ((st.sub_delay + delta) * 10.0).round() / 10.0;
                self.show_pill(&format!("{} delay {}", if st.music { "Lyrics" } else { "Subtitle" }, fmt_delay(v)), Some(gfx::ic::SUBS), None, false, now);
            }
            Command::ToggleAlwaysOnTop => {
                self.toggle_pin(st, now, out);
                return;
            }
            // A song has no pictures to step through.
            Command::FrameStep { .. } if st.music => return,
            Command::Next => {
                if !st.has_next {
                    self.show_pill("This is the last file in the folder", Some(gfx::ic::NEXT), None, false, now);
                    return;
                }
            }
            Command::Prev => {
                if !st.has_prev {
                    self.show_pill("This is the first file in the folder", Some(gfx::ic::PREV), None, false, now);
                    return;
                }
            }
            Command::OpenDialog | Command::CloseVideo => {
                self.close_popup(now);
                self.close_sheet(now);
            }
            _ => {}
        }
        let _ = data;
        out.push(c);
    }

    fn popup_key(&mut self, k: KeyCode, mods: Modifiers, st: &PlayerState, data: &UiData, now: f64, out: &mut Vec<Command>) -> bool {
        let n = self.pop_rows.len();
        match k {
            KeyCode::Escape => {
                if self.pl_drag.as_ref().map(|d| d.active).unwrap_or(false) {
                    self.pl_drag = None;
                    return true;
                }
                let sub_page = self.pop.as_ref().map(|p| matches!(p.kind, PopKind::More | PopKind::Av | PopKind::Fit) && p.page != 0).unwrap_or(false);
                if sub_page {
                    self.activate_row(Id::MoreBack, st, data, now, out);
                } else {
                    self.close_popup(now);
                }
                true
            }
            // Ctrl+Up / Ctrl+Down carries the highlighted playlist entry.
            KeyCode::Up | KeyCode::Down if mods.ctrl && self.pop.as_ref().map(|p| p.kind == PopKind::List).unwrap_or(false) => {
                let hl = self.pop.as_ref().and_then(|p| p.hl);
                if let Some((h, Id::Row(G_LIST, i))) = hl.and_then(|h| self.pop_rows.get(h).map(|r| (h, r.0))) {
                    let (i, len) = (i as usize, data.playlist.len());
                    let to = if k == KeyCode::Up { i.checked_sub(1) } else { Some(i + 1).filter(|t| *t < len) };
                    if let (Some(to), Some(pop)) = (to, self.pop.as_mut()) {
                        pop.hl = Some(if to > i { h + 1 } else { h - 1 });
                        out.push(Command::PlaylistMove { from: i, to });
                    }
                }
                true
            }
            KeyCode::Up | KeyCode::Down | KeyCode::Tab | KeyCode::Left | KeyCode::Right if n > 0 => {
                let pop = self.pop.as_mut().unwrap();
                let cur = pop.hl.filter(|i| *i < n);
                // At the edge of a result list the list moves, not the highlight.
                if let (Some(i), KeyCode::Up | KeyCode::Down) = (cur, k) {
                    let (id, r) = self.pop_rows[i];
                    let down = k == KeyCode::Down;
                    if matches!(id, Id::Row(G_HIT, _)) && self.hit_lists.values_mut().any(|l| l.step(r, down, now)) {
                        return true;
                    }
                }
                let mut idx = match k {
                    KeyCode::Up => cur.map(|i| (i + n - 1) % n).unwrap_or(n - 1),
                    KeyCode::Tab if mods.shift => cur.map(|i| (i + n - 1) % n).unwrap_or(n - 1),
                    KeyCode::Down | KeyCode::Tab => cur.map(|i| (i + 1) % n).unwrap_or(0),
                    _ => {
                        if let Some(i) = cur {
                            if let Id::FitVal(axis) = self.pop_rows[i].0 {
                                let step = if k == KeyCode::Right { 0.05 } else { -0.05 };
                                self.step_fit_axis(axis, step, st, out);
                                return true;
                            }
                            if self.pop_rows[i].0 == Id::SpeedRow {
                                self.step_speed(if k == KeyCode::Right { SPEED_STEP } else { -SPEED_STEP }, st, out);
                                return true;
                            }
                        }
                        // Left / Right: jump to the nearest row in the other column (Audio & subtitles),
                        // or leave / enter a More sub-page.
                        if pop.kind == PopKind::More {
                            if k == KeyCode::Left && pop.page != 0 {
                                self.activate_row(Id::MoreBack, st, data, now, out);
                                return true;
                            }
                            if k == KeyCode::Right {
                                if let Some(i) = cur {
                                    let id = self.pop_rows[i].0;
                                    if matches!(id, Id::Row(G_MORE, 3..=4) | Id::Row(G_FIT, FIT_MANUAL)) {
                                        self.activate_row(id, st, data, now, out);
                                    }
                                }
                                return true;
                            }
                            return true;
                        }
                        if pop.kind == PopKind::Av && pop.page != 0 && k == KeyCode::Left {
                            self.activate_row(Id::MoreBack, st, data, now, out);
                            return true;
                        }
                        let cur_r = cur.map(|i| self.pop_rows[i].1).unwrap_or_default();
                        let mut best: Option<(usize, f32)> = None;
                        for (i, (_, r)) in self.pop_rows.iter().enumerate() {
                            let side = if k == KeyCode::Left { r.cx() < cur_r.cx() - 4.0 } else { r.cx() > cur_r.cx() + 4.0 };
                            if side {
                                let d = (r.cy() - cur_r.cy()).abs();
                                if best.map(|b| d < b.1).unwrap_or(true) {
                                    best = Some((i, d));
                                }
                            }
                        }
                        match best {
                            Some((i, _)) => i,
                            None => return true,
                        }
                    }
                };
                // The film and the small plus and minus are for the mouse: the value takes the arrows.
                let mouse_only = |i: usize| matches!(self.pop_rows[i].0, Id::FitPad(_) | Id::FitGrab(_) | Id::FitStep(..));
                let back = k == KeyCode::Up || (k == KeyCode::Tab && mods.shift);
                while mouse_only(idx) && (0..n).any(|i| !mouse_only(i)) {
                    idx = if back { (idx + n - 1) % n } else { (idx + 1) % n };
                }
                let r = self.pop_rows[idx].1;
                let fixed = matches!(self.pop_rows[idx].0, Id::ListSort | Id::ListAuto | Id::ListFolder);
                let pop = self.pop.as_mut().unwrap();
                pop.set_hl(idx, r, now);
                // Keep the highlighted row in view.
                let pr = pop.rect;
                let top = pr.y + if pop.kind == PopKind::List { lists::LIST_HEAD } else { 6.0 };
                let bot = pr.b() - 6.0;
                if fixed {
                } else if r.y < top {
                    pop.scroll -= top - r.y;
                    pop.scroll_tw.out(pop.scroll, now, 0.16);
                } else if r.b() > bot {
                    pop.scroll += r.b() - bot;
                    pop.scroll_tw.out(pop.scroll, now, 0.16);
                }
                true
            }
            KeyCode::Enter => {
                // Nothing chosen here: Enter keeps its meaning for the window.
                let Some((id, _)) = self.pop.as_ref().and_then(|p| p.hl).and_then(|i| self.pop_rows.get(i).copied()) else { return false };
                self.flash_press(id, now);
                self.activate(id, st, data, now, out);
                true
            }
            _ => false,
        }
    }

    fn move_focus(&mut self, back: bool, sheet_only: bool, now: f64) {
        let list: Vec<(Id, R)> = self
            .hits
            .iter()
            .filter(|h| h.focus && (!sheet_only || h.id.is_sheet()))
            .map(|h| (h.id, h.r))
            .collect();
        if list.is_empty() {
            return;
        }
        let n = list.len();
        let cur = self.focus.and_then(|f| list.iter().position(|(id, _)| *id == f));
        let idx = match (cur, back) {
            (Some(i), false) if self.focus_vis => (i + 1) % n,
            (Some(i), true) if self.focus_vis => (i + n - 1) % n,
            (Some(i), _) => i,
            (None, false) => 0,
            (None, true) => n - 1,
        };
        let (id, r) = list[idx];
        let first = !self.focus_vis || self.focus_a.target() < 0.5;
        self.focus = Some(id);
        self.focus_vis = true;
        let v = [r.x, r.y, r.w, r.h];
        for k in 0..4 {
            if first {
                self.focus_r[k].snap(v[k]);
            } else {
                self.focus_r[k].out(v[k], now, 0.18);
            }
        }
        self.focus_a.out(1.0, now, 0.15);
        self.keep_bar(now);
        if id.is_sheet() {
            if let Some((sr, _, _)) = self.sheet_geom {
                if r.y < sr.y {
                    self.scroll_sheet(r.y - sr.y - 8.0, now);
                } else if r.b() > sr.b() {
                    self.scroll_sheet(r.b() - sr.b() + 8.0, now);
                }
            }
        }
    }

    fn drag_enter(&mut self, x: f32, y: f32, paths: &[PathBuf], st: &PlayerState, now: f64) {
        let kind = classify(paths, st);
        if kind == DragKind::Bad {
            // The label turns red and shakes once.
            self.bad_at = now;
        }
        self.drag = Some(DragInfo { kind, x, y });
        self.drag_since = now;
        self.drag_tw.out(1.0, now, 0.2);
        self.last_act = now;
    }

    fn drop(&mut self, y: f32, paths: &[PathBuf], st: &PlayerState, now: f64, out: &mut Vec<Command>) {
        let kind = classify(paths, st);
        self.drag = None;
        self.drag_tw.out(0.0, now, 0.2);
        match kind {
            DragKind::Play(p) => {
                self.close_popup(now);
                self.close_sheet(now);
                out.push(Command::OpenFile { path: p });
            }
            DragKind::Sub(path) if st.music => {
                self.show_pill("Lyrics added", Some(gfx::ic::SUBS), None, false, now);
                out.push(Command::AddSubFileIn { slot: SubSlot::Bottom, path });
            }
            DragKind::Sub(p) => {
                // One file goes where it is dropped; of two files the second one takes the other place.
                let slot = self.drop_slot(y);
                let other = if slot == SubSlot::Top { SubSlot::Bottom } else { SubSlot::Top };
                let second = paths.iter().find(|q| is_subtitle_path(q) && **q != p).cloned();
                let msg = match (&second, slot) {
                    (Some(_), _) => "Two subtitles added",
                    (None, SubSlot::Top) => "Subtitle added at the top",
                    _ => "Subtitle added at the bottom",
                };
                self.show_pill(msg, Some(gfx::ic::SUBS), None, false, now);
                out.push(Command::AddSubFileIn { slot, path: p });
                if let Some(path) = second {
                    out.push(Command::AddSubFileIn { slot: other, path });
                }
            }
            DragKind::Audio(path) => {
                self.show_pill("Sound added", Some(gfx::ic::VOL3), None, false, now);
                out.push(Command::AddAudioFile { path });
            }
            DragKind::Bad => {
                self.bad_at = now;
                if st.has_media() {
                    self.show_pill(CANT_PLAY, None, None, true, now);
                }
            }
        }
    }
}

// ---------------------------------------------------------------- free helpers

/// What a dropped file is for: a sound file goes with a film, everywhere else it plays.
pub fn classify(paths: &[PathBuf], st: &PlayerState) -> DragKind {
    let find = |f: fn(&Path) -> bool| paths.iter().find(|p| f(p)).cloned();
    if let Some(p) = find(is_video_path).or_else(|| find(Path::is_dir)) {
        return DragKind::Play(p);
    }
    if let Some(p) = find(is_subtitle_path).filter(|_| st.has_media()) {
        return DragKind::Sub(p);
    }
    match find(is_audio_path) {
        Some(p) if st.has_media() && !st.music => DragKind::Audio(p),
        Some(p) => DragKind::Play(p),
        None => DragKind::Bad,
    }
}

pub fn vol_glyph(vol: f64, muted: bool) -> char {
    if muted {
        gfx::ic::VOL_MUTE
    } else if vol <= 0.0 {
        gfx::ic::VOL0
    } else if vol < 34.0 {
        gfx::ic::VOL1
    } else if vol < 67.0 {
        gfx::ic::VOL2
    } else {
        gfx::ic::VOL3
    }
}

pub fn fmt_time(t: f64, long: bool) -> String {
    let t = if t.is_finite() { t.max(0.0) } else { 0.0 };
    let s = t.floor() as u64;
    let (h, m, sec) = (s / 3600, (s / 60) % 60, s % 60);
    if long {
        format!("{}:{:02}:{:02}", h, m, sec)
    } else {
        format!("{}:{:02}", s / 60, sec)
    }
}

pub fn fmt_speed(v: f64) -> String {
    let mut s = format!("{:.2}", v);
    while s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    format!("{}\u{00D7}", s)
}

pub fn fmt_delay(v: f64) -> String {
    if v.abs() < 0.05 {
        "0.0 s".to_string()
    } else if v > 0.0 {
        format!("+{:.1} s", v)
    } else {
        format!("\u{2212}{:.1} s", -v)
    }
}

pub fn lang_name(code: &str) -> Option<&'static str> {
    Some(match code.to_ascii_lowercase().as_str() {
        "fa" | "fas" | "per" | "prs" => "Persian",
        "en" | "eng" => "English",
        "ar" | "ara" => "Arabic",
        "fr" | "fre" | "fra" => "French",
        "de" | "ger" | "deu" => "German",
        "es" | "spa" => "Spanish",
        "it" | "ita" => "Italian",
        "pt" | "por" => "Portuguese",
        "ru" | "rus" => "Russian",
        "tr" | "tur" => "Turkish",
        "ja" | "jpn" => "Japanese",
        "ko" | "kor" => "Korean",
        "zh" | "chi" | "zho" => "Chinese",
        "hi" | "hin" => "Hindi",
        "ur" | "urd" => "Urdu",
        "nl" | "dut" | "nld" => "Dutch",
        "sv" | "swe" => "Swedish",
        "pl" | "pol" => "Polish",
        "he" | "heb" => "Hebrew",
        "ku" | "kur" => "Kurdish",
        "az" | "aze" => "Azerbaijani",
        "und" => return None,
        _ => return None,
    })
}

/// Main label of a track: the language name, else its title, else "Track N".
pub fn track_label(title: &str, lang: Option<&str>, id: i64) -> String {
    if let Some(n) = lang.and_then(lang_name) {
        return n.to_string();
    }
    if !title.trim().is_empty() {
        return title.trim().to_string();
    }
    format!("Track {}", id)
}

fn file_name(p: &str) -> String {
    Path::new(p)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| p.to_string())
}

// ---------------------------------------------------------------- the Ui impl

pub struct PlayerUi {
    gfx: Option<Gfx>,
    text: Option<Text>,
    font: Option<PathBuf>,
    s: S,
}

impl Default for PlayerUi {
    fn default() -> Self {
        Self::new()
    }
}

impl PlayerUi {
    /// The bundled Persian font is looked for next to the exe (`fonts\Vazirmatn-Medium.ttf`).
    pub fn new() -> PlayerUi {
        PlayerUi {
            gfx: None,
            text: None,
            font: gfx::find_vazir(),
            s: S::new(),
        }
    }

    /// Use an explicit font file (tests, or a different install layout).
    pub fn with_font(path: Option<PathBuf>) -> PlayerUi {
        PlayerUi {
            gfx: None,
            text: None,
            font: path,
            s: S::new(),
        }
    }

    /// Where a control was drawn in the last frame (tests and the offscreen renderer).
    pub fn rect_of(&self, id: Id) -> Option<R> {
        self.s.hit_rect(id)
    }

    /// True when the Vazirmatn font was loaded (after the first paint).
    pub fn persian_font_loaded(&self) -> bool {
        self.text.as_ref().map(|t| t.has_vazir()).unwrap_or(false)
    }
}

impl Ui for PlayerUi {
    fn paint(&mut self, cx: &mut PaintCx, st: &PlayerState, now: f64) -> PaintResult {
        let s = &mut self.s;
        s.w = cx.width;
        s.h = cx.height;
        s.dpi = cx.dpi;
        s.sync(st, &cx.data, now);
        if self.gfx.as_ref().map(|g| !g.matches(cx.d2d)).unwrap_or(true) {
            self.gfx = Gfx::new(cx.d2d).ok();
        }
        if self.text.is_none() {
            self.text = Some(Text::new(cx.dwrite, self.font.as_deref()));
        }
        let (Some(g), Some(tx)) = (self.gfx.as_mut(), self.text.as_mut()) else {
            return PaintResult::default();
        };
        let clk = Clock::new(now);
        let pal = s.pal(now);
        if s.theme_tw.running(now) {
            clk.keep();
        }
        let mot = if cx.data.reduced_motion { 0.0 } else { 1.0 };
        let mut p = P::new(cx.d2d, g, tx, pal, mot, s.w, cx.height);
        s.hits.clear();
        s.hit_lists.values_mut().for_each(|l| l.view = R::default());
        s.pop_rows.clear();
        s.dr_rows.clear();
        s.paint_all(&mut p, st, &cx.data, &clk);
        p.finish();
        PaintResult {
            animating: clk.animating(),
            tick: clk.ticking(),
            wake_at: clk.wake(),
            hide_cursor: s.hide_cursor,
        }
    }

    fn event(&mut self, ev: UiEvent, st: &PlayerState, data: &UiData, now: f64) -> Vec<Command> {
        let s = &mut self.s;
        let mut out = Vec::new();
        s.sync(st, data, now);
        match ev {
            UiEvent::MouseMove { x, y } => s.mouse_move(x, y, st, data, now, &mut out),
            UiEvent::MouseLeave => s.mouse_leave(st, now),
            UiEvent::MouseDown { x, y, button, .. } => s.mouse_down(x, y, button, st, data, now, &mut out),
            UiEvent::MouseUp { x, y, button, .. } => s.mouse_up(x, y, button, st, data, now, &mut out),
            UiEvent::DoubleClick { x, y, button } => s.double_click(x, y, button, st, data, now, &mut out),
            UiEvent::Wheel { x, y, delta, mods } => s.wheel(x, y, delta, mods, st, data, now, &mut out),
            UiEvent::SideButton { forward } => {
                let c = Command::SeekRel { seconds: if forward { 5.0 } else { -5.0 }, mode: SeekMode::Exact };
                s.key_command(c, false, st, data, now, &mut out);
            }
            UiEvent::Pinch { ratio } => s.zoom_pinch(ratio, st, data, now),
            UiEvent::Key { vk, scan, mods, repeat } => s.key(vk, scan, mods, repeat, st, data, now, &mut out),
            UiEvent::DragEnter { x, y, paths } => s.drag_enter(x, y, &paths, st, now),
            UiEvent::DragOver { x, y } => {
                if let Some(d) = &mut s.drag {
                    d.x = x;
                    d.y = y;
                }
                s.last_act = now;
            }
            UiEvent::DragLeave => {
                s.drag = None;
                s.drag_tw.out(0.0, now, 0.2);
            }
            UiEvent::Drop { y, paths, .. } => s.drop(y, &paths, st, now, &mut out),
            UiEvent::Resize { width, height } => {
                s.w = width;
                s.h = height;
                if s.tip_id != Id::None {
                    s.tip_id = Id::None;
                    s.tip_vis.snap(0.0);
                }
            }
            UiEvent::StateChanged | UiEvent::SystemThemeChanged => {}
            UiEvent::TaskbarVolume { volume, muted, dir } => {
                if st.has_media() {
                    let prev = if st.muted { 0.0 } else { st.volume as f32 };
                    s.show_taskbar_vol(volume, muted, dir, prev, now);
                }
            }
            UiEvent::Tick => {}
            UiEvent::FocusChanged { focused } => {
                if !focused {
                    if s.seek_drag {
                        let x = s.mx;
                        s.mouse_up(x, s.my, MouseButton::Left, st, data, now, &mut out);
                    }
                    (s.vol_drag, s.speed_drag) = (false, false);
                    s.press_video = None;
                    s.scroll_drag = None;
                    s.slider_drag = None;
                    (s.fit_pull, s.fit_held) = (None, None);
                    s.pl_drag = None;
                    s.release(now);
                }
            }
        }
        s.timers(st, data, now, &mut out);
        s.update_chrome(st, data, now, &mut out);
        out
    }

    fn hit_test(&self, x: f32, y: f32, st: &PlayerState) -> HitZone {
        if st.fullscreen {
            return HitZone::Client;
        }
        if let Some(h) = self.s.hits.iter().rev().find(|h| h.r.contains(x, y)) {
            return match h.id {
                Id::Min => HitZone::Minimize,
                Id::Max => HitZone::Maximize,
                Id::Close => HitZone::Close,
                Id::TabBg => HitZone::Caption,
                _ => HitZone::Client,
            };
        }
        if y < 36.0 {
            HitZone::Caption
        } else {
            HitZone::Client
        }
    }

    fn taskbar_vol_active(&self, now: f64) -> bool {
        self.s
            .tb_vol
            .as_ref()
            .is_some_and(|v| now < v.at + (TB_VOL_HOLD + TB_VOL_FOUT) as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_video_player::Keymap;

    pub(super) fn data<'a>(s: &'a Settings, k: &'a Keymap, serial: u64) -> UiData<'a> {
        UiData {
            settings: s,
            keymap: k,
            recents: &[],
            next_title: None,
            prev_title: None,
            resumed_at: None,
            open_serial: serial,
            engine_missing: false,
            system_dark: false,
            maximized: false,
            window_focused: true,
            reduced_motion: false,
            online: Box::leak(Box::new(crate::ui_api::OnlineSubs::default())),
            playlist: &[],
            update: Box::leak(Box::default()),
            sub_text: Box::leak(Box::default()),
            music: Box::leak(Box::default()),
        }
    }

    pub(super) fn playing() -> PlayerState {
        let mut st = PlayerState::default();
        st.path = Some("C:\\v\\a.mkv".into());
        st.title = "a".into();
        st.duration = 100.0;
        st.position = 10.0;
        st.paused = false;
        st.loading = false;
        st
    }

    fn key(ui: &mut PlayerUi, vk: u16, scan: u16, st: &PlayerState, d: &UiData, now: f64) -> Vec<Command> {
        ui.event(UiEvent::Key { vk, scan, mods: Modifiers::NONE, repeat: false }, st, d, now)
    }

    fn song() -> PlayerState {
        let mut st = playing();
        st.path = Some("C:\\m\\a.mp3".into());
        (st.music, st.has_next, st.has_prev) = (true, true, true);
        (st.playlist_index, st.playlist_count) = (Some(0), 2);
        st
    }

    /// Really paints, into a picture in memory on the software renderer.
    struct Canvas {
        dc: windows::Win32::Graphics::Direct2D::ID2D1DeviceContext,
        dw: windows::Win32::Graphics::DirectWrite::IDWriteFactory,
    }

    impl Canvas {
        fn new(w: u32, h: u32) -> Canvas {
            use windows::core::Interface;
            use windows::Win32::Graphics::Direct2D::{Common::*, *};
            use windows::Win32::Graphics::{Direct3D::*, Direct3D11::*, DirectWrite::*, Dxgi::Common::*, Dxgi::IDXGIDevice};
            unsafe {
                let mut dev: Option<ID3D11Device> = None;
                let none = windows::Win32::Foundation::HMODULE::default();
                D3D11CreateDevice(None, D3D_DRIVER_TYPE_WARP, none, D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut dev), None, None).unwrap();
                let dxgi: IDXGIDevice = dev.unwrap().cast().unwrap();
                let f: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).unwrap();
                let dc = f.CreateDevice(&dxgi).unwrap().CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE).unwrap();
                let props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                    ..Default::default()
                };
                dc.SetTarget(&dc.CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &props).unwrap());
                Canvas { dc, dw: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).unwrap() }
            }
        }

        /// Frames from `from` on until nothing moves (or two seconds), like the host does it.
        fn settle(&self, ui: &mut PlayerUi, st: &PlayerState, data: impl Fn() -> UiData<'static>, from: f64, w: f32, h: f32) -> PaintResult {
            let mut res = PaintResult::default();
            for i in 0..60 {
                let now = from + i as f64 / 30.0;
                ui.event(UiEvent::Tick, st, &data(), now);
                unsafe { self.dc.BeginDraw() };
                res = ui.paint(&mut PaintCx { d2d: &self.dc, dwrite: &self.dw, width: w, height: h, dpi: 96.0, data: data() }, st, now);
                unsafe { self.dc.EndDraw(None, None).unwrap() };
            }
            res
        }
    }

    fn forever<T>(v: T) -> &'static T {
        Box::leak(Box::new(v))
    }

    #[test]
    fn the_bar_and_the_playlist_show_what_fits_the_file() {
        let (s, k) = (forever(Settings::default()), forever(Keymap::default_keymap()));
        let names = forever(vec!["a".to_string(), "b".to_string()]);
        let tags = |t: &str, a: &str| rust_video_player::TrackInfo { title: t.into(), artist: a.into(), album: String::new(), duration: Some(100.0) };
        let mv = forever(crate::ui_api::MusicView { serial: 2, track: tags("Song", "Artist"), cover_done: true, tracks: vec![tags("Song", "Artist"), tags("Other", "")], ..Default::default() });
        let d = |serial: u64| move || UiData { playlist: names, music: mv, ..data(s, k, serial) };
        let c = Canvas::new(1280, 720);
        let mut ui = PlayerUi::with_font(None);
        let here = |ui: &PlayerUi, ids: &[Id]| ids.iter().map(|i| ui.rect_of(*i).is_some()).collect::<Vec<_>>();
        let ids = [Id::ModeBtn, Id::AvBtn, Id::FitBtn, Id::SpeedBtn, Id::ListBtn, Id::ListAuto, Id::Row(G_LIST, 1)];

        let film = playing();
        c.settle(&mut ui, &film, d(1), 1.0, 1280.0, 720.0);
        ui.s.toggle_drawer(3.0);
        c.settle(&mut ui, &film, d(1), 3.1, 1280.0, 720.0);
        assert_eq!(here(&ui, &ids), [false, true, true, true, true, true, true]);
        // A song: the play mode comes, sound tracks, picture size and the switch for videos go.
        let mut st = song();
        c.settle(&mut ui, &st, d(2), 6.0, 1280.0, 720.0);
        assert_eq!(here(&ui, &ids), [true, false, false, true, true, false, true]);
        let (next, mode) = (ui.rect_of(Id::Play).unwrap(), ui.rect_of(Id::ModeBtn).unwrap());
        assert!(mode.x > next.x && mode.x - next.x < 100.0, "beside Play and Next");
        assert_eq!(ui.s.title.cur, "Artist - Song");
        // The smallest window still has it, a bar that is shorter has it in More.
        ui.s.close_drawer(9.0);
        ui.event(UiEvent::MouseMove { x: 200.0, y: 120.0 }, &st, &d(2)(), 9.05);
        c.settle(&mut ui, &st, d(2), 9.1, 480.0, 270.0);
        assert!(here(&ui, &[Id::Prev, Id::Play, Id::Next, Id::ModeBtn, Id::VolIcon, Id::ListBtn]).iter().all(|v| *v));
        ui.s.toggle_drawer(12.0);
        c.settle(&mut ui, &st, d(2), 12.1, 720.0, 480.0);
        assert_eq!(here(&ui, &[Id::ModeBtn, Id::MoreBtn]), [false, true]);
        ui.s.toggle_popup(PopKind::More, None, 15.0);
        c.settle(&mut ui, &st, d(2), 15.1, 720.0, 480.0);
        assert_eq!(here(&ui, &[Id::Row(G_MORE, 5), Id::Row(G_MORE, 4)]), [true, false]);
        // Paused and at rest: no frames, no timer.
        ui.s.close_popup(18.0);
        st.paused = true;
        let res = c.settle(&mut ui, &st, d(2), 18.1, 1280.0, 720.0);
        assert!(!res.animating && res.wake_at.is_none(), "{res:?}");
    }

    #[test]
    fn play_mode_button_and_key_go_one_mode_further_only_in_music() {
        let (s, k) = (Settings::default(), Keymap::default_keymap());
        let d = data(&s, &k, 1);
        let mut st = song();
        let mut ui = PlayerUi::with_font(None);
        let mut out = Vec::new();
        ui.s.activate(Id::ModeBtn, &st, &d, 1.0, &mut out);
        assert_eq!(out, [Command::SetPlayMode { mode: PlayMode::RepeatOne }]);
        assert_eq!(ui.s.pill.as_ref().unwrap().text, "Repeat one");
        st.play_mode = PlayMode::RepeatOne;
        let r = |ui: &mut PlayerUi, st: &PlayerState, repeat: bool| ui.event(UiEvent::Key { vk: 0xC2, scan: 0x13, mods: Modifiers::NONE, repeat }, st, &d, 2.0);
        assert!(r(&mut ui, &st, false).contains(&Command::SetPlayMode { mode: PlayMode::Shuffle }));
        assert!(!r(&mut ui, &st, true).iter().any(|c| matches!(c, Command::SetPlayMode { .. })), "held down it does not race");
        assert!(!r(&mut ui, &playing(), false).iter().any(|c| matches!(c, Command::SetPlayMode { .. })));
    }

    #[test]
    fn music_has_no_up_next_no_replay_no_resume_and_hides_its_bars() {
        let (s, k) = (Settings::default(), Keymap::default_keymap());
        let mut d = data(&s, &k, 1);
        d.resumed_at = Some(40.0);
        let mut st = song();
        let mut ui = PlayerUi::with_font(None);
        ui.event(UiEvent::MouseMove { x: 300.0, y: 200.0 }, &st, &d, 0.0);
        ui.event(UiEvent::Tick, &st, &d, 20.0);
        assert!(!ui.s.chrome_on && ui.s.hide_cursor, "music hides its bars like a film");
        assert!(ui.s.resume_at.is_none());
        st.eof_reached = true;
        for t in [21.0, 24.0, 30.0] {
            let out = ui.event(UiEvent::Tick, &st, &d, t);
            assert!(!out.contains(&Command::Next), "the host starts the next song");
        }
        assert!(ui.s.upnext_at.is_none() && ui.s.replay_tw.target() == 0.0);
        // In full screen it hides even when music auto-hide is off.
        (st.eof_reached, st.fullscreen) = (false, true);
        ui.event(UiEvent::StateChanged, &st, &d, 31.0);
        ui.event(UiEvent::Tick, &st, &d, 40.0);
        assert!(!ui.s.chrome_on);
        // Ctrl+wheel is for the picture; here it stays the volume.
        let out = ui.event(UiEvent::Wheel { x: 300.0, y: 200.0, delta: -1.0, mods: Modifiers::CTRL }, &st, &d, 41.0);
        assert!(out.iter().any(|c| matches!(c, Command::SetVolume { .. })) && !out.iter().any(|c| matches!(c, Command::SetVideoTransform { .. })));
    }

    #[test]
    fn space_and_the_physical_k_key_toggle_pause() {
        let (s, k) = (Settings::default(), Keymap::default_keymap());
        let d = data(&s, &k, 1);
        let st = playing();
        let mut ui = PlayerUi::with_font(None);
        assert!(key(&mut ui, 0x20, 0x39, &st, &d, 1.0).contains(&Command::TogglePause));
        // Persian layout: the K key sends another vk, same scan code.
        assert!(key(&mut ui, 0xDE, 0x25, &st, &d, 2.0).contains(&Command::TogglePause));
    }

    #[test]
    fn digits_jump_and_escape_leaves_full_screen() {
        let (s, k) = (Settings::default(), Keymap::default_keymap());
        let d = data(&s, &k, 1);
        let mut st = playing();
        let mut ui = PlayerUi::with_font(None);
        let out = key(&mut ui, 0x00, 0x06, &st, &d, 1.0); // digit 5
        assert!(out.contains(&Command::SeekAbs { seconds: 50.0, mode: SeekMode::Keyframe }));
        st.fullscreen = true;
        let out = key(&mut ui, 0x1B, 0x01, &st, &d, 2.0);
        assert!(out.contains(&Command::SetFullscreen { fullscreen: false }));
    }

    #[test]
    fn volume_keys_send_absolute_volume_within_200() {
        let (s, k) = (Settings::default(), Keymap::default_keymap());
        let d = data(&s, &k, 1);
        let mut st = playing();
        st.volume = 198.0;
        let mut ui = PlayerUi::with_font(None);
        let out = key(&mut ui, 0x26, 0x48, &st, &d, 1.0);
        assert!(out.contains(&Command::SetVolume { volume: 200.0 }));
    }

    /// The board as it is drawn at a place, without drawing it.
    fn fit_board(ui: &mut PlayerUi, parts: &[(Id, R)]) {
        ui.s.fit_geom = (200.0, 150.0, 80.0, 45.0);
        ui.s.hits = vec![Hit { r: R::new(0.0, 0.0, 400.0, 300.0), id: Id::PopupBg, focus: false }];
        ui.s.hits.extend(parts.iter().map(|(id, r)| Hit { r: *r, id: *id, focus: false }));
        ui.s.pop_rows = parts.to_vec();
    }

    fn tf(zoom: f64, scale_x: f64, scale_y: f64) -> Command {
        // What the mouse gives is not round to the last digit.
        let r = |v: f64| (v * 1000.0).round() / 1000.0;
        Command::SetVideoTransform { zoom: r(zoom), scale_x: r(scale_x), scale_y: r(scale_y) }
    }

    /// The picture changes of `out` on three digits.
    fn rounded(out: Vec<Command>) -> Vec<Command> {
        let f = |c| if let Command::SetVideoTransform { zoom, scale_x, scale_y } = c { tf(zoom, scale_x, scale_y) } else { c };
        out.into_iter().map(f).collect()
    }

    /// Frames until the picture size has arrived; gives every size on the way.
    fn glide(ui: &mut PlayerUi, st: &mut PlayerState, d: &UiData, from: f64) -> Vec<[f64; 3]> {
        let mut way = Vec::new();
        for i in 1..120 {
            for c in ui.event(UiEvent::Tick, st, d, from + i as f64 / 60.0) {
                if let Command::SetVideoTransform { zoom, scale_x, scale_y } = c {
                    (st.video_zoom, st.video_scale_x, st.video_scale_y) = (zoom, scale_x, scale_y);
                    way.push([zoom, scale_x, scale_y]);
                }
            }
        }
        way
    }

    #[test]
    fn the_film_is_pulled_at_its_edges_and_corners() {
        let (s, k) = (Settings::default(), Keymap::default_keymap());
        let d = data(&s, &k, 1);
        let mut st = playing();
        let mut ui = PlayerUi::with_font(None);
        ui.event(UiEvent::StateChanged, &st, &d, 0.9);
        ui.s.toggle_popup(PopKind::Fit, None, 1.0);
        let film = (Id::FitGrab(0), R::new(120.0, 105.0, 160.0, 90.0));
        let right = (Id::FitGrab(1), R::new(268.0, 120.0, 24.0, 60.0));
        let top = (Id::FitGrab(2), R::new(140.0, 93.0, 120.0, 24.0));
        fit_board(&mut ui, &[(Id::FitPad(0), R::new(50.0, 70.0, 300.0, 160.0)), film, right, top]);
        let (l, m) = (MouseButton::Left, Modifiers::NONE);
        let drag = |ui: &mut PlayerUi, st: &PlayerState, a: (f32, f32), b: (f32, f32), now: f64| {
            ui.event(UiEvent::MouseDown { x: a.0, y: a.1, button: l, mods: m }, st, &d, now);
            let out = ui.event(UiEvent::MouseMove { x: b.0, y: b.1 }, st, &d, now + 0.05);
            assert!(ui.s.fit_pull.is_some());
            ui.event(UiEvent::MouseUp { x: b.0, y: b.1, button: l, mods: m }, st, &d, now + 0.1);
            assert!(ui.s.fit_pull.is_none());
            assert!(!out.contains(&Command::WindowStartDrag));
            rounded(out)
        };
        // Right edge out: only the width. Top edge up: only the height. The film itself: the size.
        assert!(drag(&mut ui, &st, (280.0, 150.0), (304.0, 150.0), 1.1).contains(&tf(1.0, 1.3, 1.0)));
        assert!(drag(&mut ui, &st, (200.0, 105.0), (200.0, 87.0), 2.1).contains(&tf(1.0, 1.0, 1.4)));
        assert!(drag(&mut ui, &st, (240.0, 140.0), (272.0, 140.0), 3.1).contains(&tf(1.2, 1.0, 1.0)));
        // Near 100 % it holds on.
        assert!(!drag(&mut ui, &st, (280.0, 150.0), (282.0, 150.0), 4.1).iter().any(|c| matches!(c, Command::SetVideoTransform { .. })));
        // A double click on an edge puts that direction back.
        (st.video_zoom, st.video_scale_x) = (1.25, 0.85);
        let out = ui.event(UiEvent::DoubleClick { x: 280.0, y: 150.0, button: l }, &st, &d, 5.1);
        assert!(out.contains(&tf(1.25, 1.0, 1.0)), "{out:?}");
    }

    #[test]
    fn picture_size_steps_hold_wheel_keys_and_reset() {
        let mut s = Settings::default();
        s.video_fit = "fill".into();
        let k = Keymap::default_keymap();
        let d = data(&s, &k, 1);
        let mut st = playing();
        (st.video_zoom, st.video_scale_x) = (1.25, 0.85);
        let mut ui = PlayerUi::with_font(None);
        ui.event(UiEvent::StateChanged, &st, &d, 0.9);
        ui.s.toggle_popup(PopKind::Fit, None, 1.0);
        let plus = (Id::FitStep(0, true), R::new(60.0, 240.0, 30.0, 40.0));
        let val = (Id::FitVal(1), R::new(130.0, 240.0, 40.0, 40.0));
        let rst = (Id::FitReset, R::new(350.0, 240.0, 34.0, 40.0));
        fit_board(&mut ui, &[(Id::FitPad(0), R::new(50.0, 70.0, 300.0, 160.0)), plus, val, rst]);
        let (l, m) = (MouseButton::Left, Modifiers::NONE);
        let down = |ui: &mut PlayerUi, st: &PlayerState, r: R, now: f64| ui.event(UiEvent::MouseDown { x: r.cx(), y: r.cy(), button: l, mods: m }, st, &d, now);
        let up = |ui: &mut PlayerUi, st: &PlayerState, r: R, now: f64| ui.event(UiEvent::MouseUp { x: r.cx(), y: r.cy(), button: l, mods: m }, st, &d, now);
        // One step at once; held down it goes on, one percent after the other, until the button is let go.
        assert!(down(&mut ui, &st, plus.1, 1.1).contains(&tf(1.3, 0.85, 1.0)));
        st.video_zoom = 1.3;
        let quiet = |out: Vec<Command>| !out.iter().any(|c| matches!(c, Command::SetVideoTransform { .. }));
        assert!(quiet(ui.event(UiEvent::Tick, &st, &d, 1.3)));
        assert!(ui.event(UiEvent::Tick, &st, &d, 1.5).contains(&tf(1.31, 0.85, 1.0)));
        assert!(quiet(up(&mut ui, &st, plus.1, 1.52)));
        assert!(quiet(ui.event(UiEvent::Tick, &st, &d, 2.0)));
        // The wheel over the board changes the size, over a value that one.
        let mut s3 = st.clone();
        ui.event(UiEvent::Wheel { x: 80.0, y: 90.0, delta: 1.0, mods: m }, &s3, &d, 2.1);
        glide(&mut ui, &mut s3, &d, 2.1);
        assert!((s3.video_zoom - 1.3 * 0.05f64.exp()).abs() < 1e-3 && s3.video_scale_x == 0.85, "{s3:?}");
        let mut s3 = st.clone();
        ui.event(UiEvent::Wheel { x: val.1.cx(), y: val.1.cy(), delta: -1.0, mods: m }, &s3, &d, 4.2);
        glide(&mut ui, &mut s3, &d, 4.2);
        assert!((s3.video_scale_x - 0.85 * (-0.05f64).exp()).abs() < 1e-3 && s3.video_zoom == 1.3, "{s3:?}");
        // Arrow keys skip what is for the mouse.
        key(&mut ui, 0x28, 0xE050, &st, &d, 2.3);
        assert!(key(&mut ui, 0x27, 0xE04D, &st, &d, 2.4).contains(&tf(1.3, 0.9, 1.0)));
        // A click on the value resets it, the last button resets everything.
        down(&mut ui, &st, val.1, 2.5);
        assert!(up(&mut ui, &st, val.1, 2.55).contains(&tf(1.3, 1.0, 1.0)));
        down(&mut ui, &st, rst.1, 2.6);
        let out = up(&mut ui, &st, rst.1, 2.65);
        assert!(out.contains(&tf(1.0, 1.0, 1.0)));
        assert!(!out.iter().any(|c| matches!(c, Command::UpdateSettings { .. })), "the preset stays: {out:?}");
        // A preset ends what was changed by hand.
        let out = {
            let mut o = Vec::new();
            ui.s.activate(Id::Row(G_FIT, 2), &st, &d, 2.7, &mut o);
            o
        };
        assert!(out.contains(&tf(1.0, 1.0, 1.0)));
        assert!(out.iter().any(|c| matches!(c, Command::UpdateSettings { settings } if settings.video_fit == "stretch")), "{out:?}");
    }

    #[test]
    fn the_wheel_and_a_pinch_zoom_without_steps() {
        let (s, k) = (Settings::default(), Keymap::default_keymap());
        let d = data(&s, &k, 1);
        let mut st = playing();
        let mut ui = PlayerUi::with_font(None);
        let wheel = |ui: &mut PlayerUi, st: &PlayerState, delta: f32, now: f64| {
            let out = ui.event(UiEvent::Wheel { x: 600.0, y: 200.0, delta, mods: Modifiers::CTRL }, st, &d, now);
            assert!(!out.iter().any(|c| matches!(c, Command::SetVolume { .. })));
        };
        // One notch is a way of many small steps, always in the same direction.
        wheel(&mut ui, &st, 1.0, 1.0);
        let way = glide(&mut ui, &mut st, &d, 1.0);
        assert!(way.len() > 8, "{way:?}");
        let mut last = 1.0;
        for w in &way {
            assert!(w[0] > last && w[0] - last < 0.02 && w[1..] == [1.0, 1.0], "{way:?}");
            last = w[0];
        }
        assert!((st.video_zoom - 0.05f64.exp()).abs() < 1e-3);
        assert!(ui.event(UiEvent::Tick, &st, &d, 9.0).is_empty(), "then it is quiet");
        // Two notches back: the first one ends near 100 %, the second goes on.
        for _ in 0..2 {
            wheel(&mut ui, &st, -1.0, 10.0);
        }
        glide(&mut ui, &mut st, &d, 10.0);
        assert!(st.video_zoom < 1.0 && st.video_zoom > 0.94, "a second notch goes on: {}", st.video_zoom);
        // A pinch follows the fingers to any size.
        for _ in 0..20 {
            ui.event(UiEvent::Pinch { ratio: 1.0173 }, &st, &d, 20.0);
        }
        glide(&mut ui, &mut st, &d, 20.1);
        let z = st.video_zoom;
        assert!(z > 1.0 && ((z * 100.0).fract() > 0.01), "{z}");
        // Another film, or another hand on the picture: the way ends.
        wheel(&mut ui, &st, 1.0, 30.0);
        st.video_zoom = 1.6;
        assert!(glide(&mut ui, &mut st, &d, 30.0).is_empty());
        assert_eq!(st.video_zoom, 1.6);
    }

    #[test]
    fn a_click_opens_the_speed_slider() {
        let (s, k) = (Settings::default(), Keymap::default_keymap());
        let d = data(&s, &k, 1);
        let mut st = playing();
        let mut ui = PlayerUi::with_font(None);
        let (bar, btn) = (R::new(600.0, 600.0, 116.0, 28.0), R::new(716.0, 594.0, 50.0, 40.0));
        ui.s.hits = vec![Hit { r: bar, id: Id::SpeedSlider, focus: false }, Hit { r: btn, id: Id::SpeedBtn, focus: true }];
        ui.s.speed_geom = Some((610.0, 706.0));
        let (l, m) = (MouseButton::Left, Modifiers::NONE);
        ui.event(UiEvent::MouseMove { x: btn.cx(), y: btn.cy() }, &st, &d, 1.0);
        assert!(!ui.s.speed_on, "pointing at the number opens nothing");
        let click = |ui: &mut PlayerUi, x: f32, y: f32, now: f64| {
            let mut out = ui.event(UiEvent::MouseDown { x, y, button: l, mods: m }, &st, &d, now);
            out.extend(ui.event(UiEvent::MouseUp { x, y, button: l, mods: m }, &st, &d, now + 0.02));
            out
        };
        // Opens and closes with the button, closes with Esc and with a click elsewhere, which does nothing more.
        let out = click(&mut ui, btn.cx(), btn.cy(), 1.01);
        assert!(ui.s.speed_on && !out.iter().any(|c| matches!(c, Command::SetSpeed { .. })), "{out:?}");
        click(&mut ui, btn.cx(), btn.cy(), 1.02);
        assert!(!ui.s.speed_on);
        click(&mut ui, btn.cx(), btn.cy(), 1.03);
        ui.event(UiEvent::Key { vk: 0x1B, scan: 1, mods: m, repeat: false }, &st, &d, 1.04);
        assert!(!ui.s.speed_on);
        click(&mut ui, btn.cx(), btn.cy(), 1.05);
        let out = click(&mut ui, 300.0, 200.0, 1.06);
        assert!(!ui.s.speed_on && !out.iter().any(|c| matches!(c, Command::TogglePause | Command::SetPaused { .. })), "{out:?}");
        click(&mut ui, btn.cx(), btn.cy(), 1.07);
        let out = ui.event(UiEvent::MouseDown { x: 706.0, y: 614.0, button: l, mods: m }, &st, &d, 1.1);
        assert!(out.contains(&Command::SetSpeed { speed: 2.0 }), "{out:?}");
        st.speed = 2.0;
        // The drag goes on outside the track; 1x holds on a little.
        let out = ui.event(UiEvent::MouseMove { x: 661.0, y: 500.0 }, &st, &d, 1.2);
        assert!(out.contains(&Command::SetSpeed { speed: 1.0 }), "{out:?}");
        let out = ui.event(UiEvent::MouseMove { x: 100.0, y: 500.0 }, &st, &d, 1.3);
        assert!(out.contains(&Command::SetSpeed { speed: 0.5 }), "{out:?}");
        ui.event(UiEvent::MouseUp { x: 100.0, y: 500.0, button: l, mods: m }, &st, &d, 1.4);
        assert!(!ui.s.speed_drag && ui.s.speed_on, "it stays open when the pointer leaves");
        // Wheel over it: the speed, not the volume.
        st.speed = 1.5;
        let out = ui.event(UiEvent::Wheel { x: btn.cx(), y: btn.cy(), delta: 1.0, mods: m }, &st, &d, 2.0);
        assert!(out.contains(&Command::SetSpeed { speed: 1.6 }) && !out.iter().any(|c| matches!(c, Command::SetVolume { .. })), "{out:?}");
    }

    #[test]
    fn settings_gear_opens_on_first_click_even_over_open_popup_or_update_card() {
        let (s, k) = (Settings::default(), Keymap::default_keymap());
        let d = data(&s, &k, 1);
        let st = playing();
        let mut ui = PlayerUi::with_font(None);
        let gear = R::new(820.0, 0.0, 40.0, 36.0);
        ui.s.hits = vec![Hit { r: gear, id: Id::Gear, focus: true }];

        ui.s.toggle_popup(PopKind::Fit, None, 1.0);
        assert!(ui.s.pop.is_some());
        ui.event(UiEvent::MouseDown { x: gear.cx(), y: gear.cy(), button: MouseButton::Left, mods: Modifiers::NONE }, &st, &d, 1.1);
        ui.event(UiEvent::MouseUp { x: gear.cx(), y: gear.cy(), button: MouseButton::Left, mods: Modifiers::NONE }, &st, &d, 1.15);
        assert!(ui.s.sheet_open, "Gear must open Settings on the first click even when a popup is open");
        assert!(ui.s.pop.is_none());

        ui.s.close_sheet(1.2);
        ui.s.upd_open = true;
        ui.event(UiEvent::MouseDown { x: gear.cx(), y: gear.cy(), button: MouseButton::Left, mods: Modifiers::NONE }, &st, &d, 1.3);
        ui.event(UiEvent::MouseUp { x: gear.cx(), y: gear.cy(), button: MouseButton::Left, mods: Modifiers::NONE }, &st, &d, 1.35);
        assert!(ui.s.sheet_open, "Gear must open Settings on the first click even when the update card is open");
        assert!(!ui.s.upd_open);
    }

    #[test]
    fn fullscreen_top_strip_drag_emits_window_start_drag() {
        let (s, k) = (Settings::default(), Keymap::default_keymap());
        let d = data(&s, &k, 1);
        let mut st = playing();
        st.fullscreen = true;
        let mut ui = PlayerUi::with_font(None);
        ui.event(UiEvent::MouseDown { x: 400.0, y: 12.0, button: MouseButton::Left, mods: Modifiers::NONE }, &st, &d, 1.0);
        let out = ui.event(UiEvent::MouseMove { x: 400.0, y: 24.0 }, &st, &d, 1.05);
        assert!(out.contains(&Command::WindowStartDrag), "dragging down from top strip in fullscreen should restore/drag: {out:?}");
    }

    #[test]
    fn controls_hide_after_idle_and_subtitles_follow_the_bar() {
        let (s, k) = (Settings::default(), Keymap::default_keymap());
        let d = data(&s, &k, 1);
        let st = playing();
        let mut ui = PlayerUi::with_font(None);
        ui.event(UiEvent::MouseMove { x: 300.0, y: 200.0 }, &st, &d, 0.0);
        assert!(ui.s.chrome_on);
        let out = ui.event(UiEvent::Tick, &st, &d, 1.0);
        assert!(out.contains(&Command::SetSubMargin { margin_px: 96 }), "{:?}", out);
        ui.event(UiEvent::Tick, &st, &d, 2.6);
        assert!(!ui.s.chrome_on, "bar hides after 2.5 s of no movement");
        assert!(ui.s.hide_cursor);
        let out = ui.event(UiEvent::Tick, &st, &d, 3.2);
        assert!(out.contains(&Command::SetSubMargin { margin_px: 0 }), "{:?}", out);
        // A pause never brings the bars back.
        let mut paused = st.clone();
        paused.paused = true;
        ui.event(UiEvent::StateChanged, &paused, &d, 3.3);
        assert!(!ui.s.chrome_on, "pause keeps bars hidden");
    }

    #[test]
    fn click_and_double_click_toggle_once() {
        let (s, k) = (Settings::default(), Keymap::default_keymap());
        let d = data(&s, &k, 1);
        let st = playing();
        let mut ui = PlayerUi::with_font(None);
        let l = MouseButton::Left;
        let m = Modifiers::NONE;
        let toggles = |out: &[Command]| out.iter().filter(|c| matches!(c, Command::TogglePause | Command::SetPaused { .. })).count();
        ui.event(UiEvent::MouseDown { x: 400.0, y: 200.0, button: l, mods: m }, &st, &d, 1.0);
        let out = ui.event(UiEvent::MouseUp { x: 400.0, y: 200.0, button: l, mods: m }, &st, &d, 1.05);
        assert_eq!(toggles(&out), 1, "at once: {out:?}");
        let mut out = ui.event(UiEvent::DoubleClick { x: 400.0, y: 200.0, button: l }, &st, &d, 1.15);
        out.extend(ui.event(UiEvent::MouseUp { x: 400.0, y: 200.0, button: l, mods: m }, &st, &d, 1.2));
        out.extend(ui.event(UiEvent::Tick, &st, &d, 1.6));
        assert_eq!(toggles(&out), 0, "the second click does nothing: {out:?}");
        assert!(!out.contains(&Command::ToggleFullscreen));
        // The strip at the top of full screen still leaves it.
        let mut full = st.clone();
        full.fullscreen = true;
        let out = ui.event(UiEvent::DoubleClick { x: 300.0, y: 10.0, button: l }, &full, &d, 3.0);
        assert!(out.contains(&Command::ToggleFullscreen), "{out:?}");
        // Dragging the video moves the window.
        ui.event(UiEvent::MouseDown { x: 400.0, y: 200.0, button: l, mods: m }, &st, &d, 5.0);
        let out = ui.event(UiEvent::MouseMove { x: 410.0, y: 204.0 }, &st, &d, 5.05);
        assert!(out.contains(&Command::WindowStartDrag));
    }

    #[test]
    fn seeking_by_key_or_side_button_leaves_the_bars() {
        let (s, k) = (Settings::default(), Keymap::default_keymap());
        let d = data(&s, &k, 1);
        let st = playing();
        let mut ui = PlayerUi::with_font(None);
        ui.event(UiEvent::MouseMove { x: 400.0, y: 200.0 }, &st, &d, 1.0);
        ui.event(UiEvent::Tick, &st, &d, 5.0);
        assert!(!ui.s.chrome_on);
        let right = UiEvent::Key { vk: 0x27, scan: 0x14D, mods: Modifiers::NONE, repeat: false };
        let five = UiEvent::Key { vk: 0x35, scan: 6, mods: Modifiers::NONE, repeat: false };
        for (i, ev) in [right.clone(), five, UiEvent::SideButton { forward: false }].into_iter().enumerate() {
            let t = 6.0 + i as f64;
            let out = ui.event(ev, &st, &d, t);
            assert!(out.iter().any(|c| matches!(c, Command::SeekRel { .. } | Command::SeekAbs { .. })), "{i}: {out:?}");
            ui.event(UiEvent::Tick, &st, &d, t + 0.1);
            assert!(!ui.s.chrome_on, "{i}");
        }
        // Bars that are there stay as long as before.
        ui.event(UiEvent::MouseMove { x: 410.0, y: 210.0 }, &st, &d, 10.0);
        ui.event(right, &st, &d, 12.0);
        ui.event(UiEvent::Tick, &st, &d, 14.0);
        assert!(ui.s.chrome_on);
    }

    #[test]
    fn keyboard_actions_never_wake_hidden_bars_but_mouse_does() {
        let (s, k) = (Settings::default(), Keymap::default_keymap());
        let d = data(&s, &k, 1);
        let mut st = playing();
        let mut ui = PlayerUi::with_font(None);
        ui.event(UiEvent::MouseMove { x: 400.0, y: 200.0 }, &st, &d, 1.0);
        ui.event(UiEvent::Tick, &st, &d, 5.0);
        assert!(!ui.s.chrome_on);

        // Space (pause) must not wake bars, even after StateChanged reflects paused = true.
        let out = key(&mut ui, 0x20, 0x39, &st, &d, 6.0);
        assert!(out.contains(&Command::TogglePause));
        st.paused = true;
        ui.event(UiEvent::StateChanged, &st, &d, 6.05);
        assert!(!ui.s.chrome_on, "keyboard pause must not wake hidden bars");

        // Seek while paused, resume, volume up, fullscreen toggle, track switch, and Tab keep bars hidden.
        key(&mut ui, 0x27, 0xE04D, &st, &d, 6.5);
        assert!(!ui.s.chrome_on, "keyboard seek while paused must not wake bars");
        st.paused = false;
        ui.event(UiEvent::StateChanged, &st, &d, 7.0);
        key(&mut ui, 0x26, 0xE048, &st, &d, 7.5); // volume up
        assert!(!ui.s.chrome_on, "volume key must not wake bars");
        st.fullscreen = true;
        ui.event(UiEvent::StateChanged, &st, &d, 8.0);
        assert!(!ui.s.chrome_on, "fullscreen toggle while hidden must not wake bars");
        st.loading = true;
        let d_next = data(&s, &k, 2);
        ui.event(UiEvent::StateChanged, &st, &d_next, 8.5);
        assert!(!ui.s.chrome_on, "next/prev loading while hidden must not wake bars");
        st.loading = false;
        ui.event(UiEvent::StateChanged, &st, &d_next, 9.0);
        assert!(!ui.s.chrome_on, "next/prev file open while hidden must not wake bars");
        key(&mut ui, 0x09, 0x0F, &st, &d_next, 9.5); // Tab
        assert!(!ui.s.chrome_on, "Tab must not wake bars");

        // Real mouse move wakes the bars, both while playing and while paused.
        ui.event(UiEvent::MouseMove { x: 420.0, y: 210.0 }, &st, &d_next, 10.0);
        assert!(ui.s.chrome_on, "mouse move must wake bars while playing");

        // Shown bars idle-hide while paused, as while playing.
        st.paused = true;
        ui.event(UiEvent::StateChanged, &st, &d_next, 11.0);
        ui.event(UiEvent::Tick, &st, &d_next, 11.5);
        assert!(ui.s.chrome_on, "bars stay right after the pause");
        ui.event(UiEvent::Tick, &st, &d_next, 20.0);
        assert!(!ui.s.chrome_on, "idle bars hide while paused when the setting is off");

        // Resume, let them hide, pause hidden, then mouse move wakes them while paused.
        st.paused = false;
        ui.event(UiEvent::StateChanged, &st, &d_next, 21.0);
        assert!(!ui.s.chrome_on);
        st.paused = true;
        ui.event(UiEvent::StateChanged, &st, &d_next, 22.0);
        assert!(!ui.s.chrome_on);
        ui.event(UiEvent::MouseMove { x: 450.0, y: 230.0 }, &st, &d_next, 23.0);
        assert!(ui.s.chrome_on, "mouse move must wake bars while paused");
    }

    #[test]
    fn music_auto_hide_on_and_off() {
        let (k, st) = (Keymap::default_keymap(), song());
        // Music hides the bars after 2.5 s in a normal window too.
        let s_on = Settings::default();
        let d_on = data(&s_on, &k, 1);
        let mut ui = PlayerUi::with_font(None);
        ui.event(UiEvent::MouseMove { x: 200.0, y: 200.0 }, &st, &d_on, 0.0);
        assert!(ui.s.chrome_on);
        ui.event(UiEvent::Tick, &st, &d_on, 2.6);
        assert!(!ui.s.chrome_on, "music window hides the bars");
        assert!(ui.s.hide_cursor);
    }

    #[test]
    fn taskbar_volume_does_not_wake_bars_and_fades_out() {
        let (s, k) = (Settings::default(), Keymap::default_keymap());
        let d = data(&s, &k, 1);
        let mut st = playing();
        st.volume = 50.0;
        let mut ui = PlayerUi::with_font(None);
        ui.event(UiEvent::MouseMove { x: 300.0, y: 200.0 }, &st, &d, 0.0);
        ui.event(UiEvent::Tick, &st, &d, 5.0);
        assert!(!ui.s.chrome_on);

        ui.event(UiEvent::TaskbarVolume { volume: 55.0, muted: false, dir: 1 }, &st, &d, 6.0);
        assert!(!ui.s.chrome_on, "taskbar wheel must not wake bars");
        let first_since = ui.s.tb_vol.as_ref().expect("indicator shown").since;
        assert_eq!(ui.s.tb_vol_tw.target(), 55.0);

        // Rapid second notch updates value/at/dir without restarting fade-in `since`.
        st.volume = 55.0;
        ui.event(UiEvent::TaskbarVolume { volume: 60.0, muted: false, dir: 1 }, &st, &d, 6.2);
        let tv = ui.s.tb_vol.as_ref().unwrap();
        assert_eq!(tv.since, first_since, "fade-in must not restart on consecutive notches");
        assert_eq!((tv.volume, tv.dir), (60.0, 1));

        // Still active at +0.8 s, cleared after ~1.2 s from last notch.
        assert!(ui.taskbar_vol_active(7.0));
        ui.event(UiEvent::Tick, &st, &d, 7.0);
        assert!(ui.s.tb_vol.is_some());
        assert!(!ui.taskbar_vol_active(7.45));
        ui.event(UiEvent::Tick, &st, &d, 7.45);
        assert!(ui.s.tb_vol.is_none(), "indicator fades out ~1.2 s after last notch");

        // Works in music mode too without waking bars.
        let mst = song();
        let dm = data(&s, &k, 2);
        ui.event(UiEvent::StateChanged, &mst, &dm, 8.0);
        assert!(!ui.s.chrome_on);
        ui.event(UiEvent::TaskbarVolume { volume: 40.0, muted: false, dir: -1 }, &mst, &dm, 9.0);
        assert!(!ui.s.chrome_on);
        assert_eq!(ui.s.tb_vol.as_ref().map(|v| (v.volume, v.dir)), Some((40.0, -1)));
    }

    #[test]
    fn drops_are_classified() {
        let f = |n: &str| vec![PathBuf::from(n)];
        let (v, s, song, bad) = (f("C:\\a\\film.MKV"), f("C:\\a\\film.fa.srt"), f("C:\\a\\song.Mp3"), f("C:\\a\\notes.txt"));
        let (idle, film, mut music) = (PlayerState::default(), playing(), playing());
        music.music = true;
        assert_eq!(classify(&v, &idle), DragKind::Play(v[0].clone()));
        assert_eq!(classify(&s, &film), DragKind::Sub(s[0].clone()));
        assert_eq!(classify(&s, &idle), DragKind::Bad);
        assert_eq!(classify(&bad, &film), DragKind::Bad);
        // A sound file plays, only with a film it becomes its sound.
        assert_eq!(classify(&song, &idle), DragKind::Play(song[0].clone()));
        assert_eq!(classify(&song, &music), DragKind::Play(song[0].clone()));
        assert_eq!(classify(&song, &film), DragKind::Audio(song[0].clone()));
        assert_eq!(classify(&[song[0].clone(), v[0].clone()], &music), DragKind::Play(v[0].clone()));
    }

    #[test]
    fn labels_format() {
        assert_eq!(fmt_time(228.0, false), "3:48");
        assert_eq!(fmt_time(3725.0, true), "1:02:05");
        assert_eq!(fmt_speed(1.0), "1\u{00D7}");
        assert_eq!(fmt_speed(1.25), "1.25\u{00D7}");
        assert_eq!(fmt_speed(0.5), "0.5\u{00D7}");
        assert_eq!(fmt_delay(0.3), "+0.3 s");
        assert_eq!(fmt_delay(-0.1), "\u{2212}0.1 s");
        assert_eq!(fmt_delay(0.0), "0.0 s");
        assert_eq!(draw::remaining_text(1440.0), "24 min left");
        assert_eq!(track_label("", Some("per"), 2), "Persian");
        assert_eq!(track_label("Director", None, 3), "Director");
        assert_eq!(track_label("", None, 4), "Track 4");
        assert!(gfx::is_rtl("فصل ۱"));
        assert!(!gfx::is_rtl("12 Angry Men"));
    }

    #[test]
    fn subtitle_drop_zones_route_top_bottom_and_pair() {
        let (s, k) = (Settings::default(), Keymap::default_keymap());
        let d = data(&s, &k, 1);
        let st = playing();
        let mut ui = PlayerUi::with_font(None);
        ui.event(UiEvent::Resize { width: 1000.0, height: 600.0 }, &st, &d, 0.0);

        let fa = PathBuf::from(r"C:\v\movie.fa.srt");
        let en = PathBuf::from(r"C:\v\movie.en.srt");

        // Single file in upper half -> Top.
        let out = ui.event(UiEvent::Drop { x: 400.0, y: 120.0, paths: vec![fa.clone()] }, &st, &d, 1.0);
        assert!(out.contains(&Command::AddSubFileIn { slot: SubSlot::Top, path: fa.clone() }), "{out:?}");

        // Single file in lower half -> Bottom.
        let out = ui.event(UiEvent::Drop { x: 400.0, y: 480.0, paths: vec![en.clone()] }, &st, &d, 2.0);
        assert!(out.contains(&Command::AddSubFileIn { slot: SubSlot::Bottom, path: en.clone() }), "{out:?}");

        // Two files dropped in upper half -> first Top, second Bottom.
        let out = ui.event(UiEvent::Drop { x: 400.0, y: 150.0, paths: vec![fa.clone(), en.clone()] }, &st, &d, 3.0);
        assert!(out.contains(&Command::AddSubFileIn { slot: SubSlot::Top, path: fa.clone() }), "{out:?}");
        assert!(out.contains(&Command::AddSubFileIn { slot: SubSlot::Bottom, path: en.clone() }), "{out:?}");

        // Two files dropped in lower half -> first Bottom, second Top.
        let out = ui.event(UiEvent::Drop { x: 400.0, y: 450.0, paths: vec![en.clone(), fa.clone()] }, &st, &d, 4.0);
        assert!(out.contains(&Command::AddSubFileIn { slot: SubSlot::Bottom, path: en }), "{out:?}");
        assert!(out.contains(&Command::AddSubFileIn { slot: SubSlot::Top, path: fa }), "{out:?}");
    }

    #[test]
    fn playlist_ctrl_arrows_send_move_and_respect_bounds() {
        let (s, k) = (Settings::default(), Keymap::default_keymap());
        let playlist = vec!["Ep 1".to_string(), "Ep 2".to_string(), "Ep 3".to_string()];
        let mut d = data(&s, &k, 1);
        d.playlist = &playlist;
        let st = playing();
        let mut ui = PlayerUi::with_font(None);

        ui.s.toggle_drawer(1.0);
        ui.s.dr_rows = vec![
            (Id::ListSort, R::new(700.0, 100.0, 100.0, 28.0)),
            (Id::ListAuto, R::new(600.0, 140.0, 300.0, 40.0)),
            (Id::Row(G_LIST, 0), R::new(600.0, 188.0, 300.0, 40.0)),
            (Id::Row(G_LIST, 1), R::new(600.0, 228.0, 300.0, 40.0)),
            (Id::Row(G_LIST, 2), R::new(600.0, 268.0, 300.0, 40.0)),
        ];
        ui.s.hover = Id::Row(G_LIST, 1);

        // Ctrl+Down moves item 1 -> 2 and follows highlight to index 4.
        let out = ui.event(UiEvent::Key { vk: 0x28, scan: 0xE050, mods: Modifiers::CTRL, repeat: false }, &st, &d, 1.5);
        assert!(out.contains(&Command::PlaylistMove { from: 1, to: 2 }), "{out:?}");
        assert_eq!(ui.s.hover, Id::Row(G_LIST, 2));

        // Ctrl+Down at bottom edge is a no-op (does not leak to volume down).
        let out = ui.event(UiEvent::Key { vk: 0x28, scan: 0xE050, mods: Modifiers::CTRL, repeat: false }, &st, &d, 2.0);
        assert!(!out.iter().any(|c| matches!(c, Command::PlaylistMove { .. } | Command::SetVolume { .. } | Command::AdjustVolume { .. })), "{out:?}");

        // Ctrl+Up moves item 2 -> 1 and follows highlight back to index 3.
        let out = ui.event(UiEvent::Key { vk: 0x26, scan: 0xE048, mods: Modifiers::CTRL, repeat: false }, &st, &d, 2.5);
        assert!(out.contains(&Command::PlaylistMove { from: 2, to: 1 }), "{out:?}");
        assert_eq!(ui.s.hover, Id::Row(G_LIST, 1));
    }

    #[test]
    fn escape_cancels_active_playlist_row_drag_without_moving() {
        let (s, k) = (Settings::default(), Keymap::default_keymap());
        let playlist = vec!["A".to_string(), "B".to_string(), "C".to_string()];
        let mut d = data(&s, &k, 1);
        d.playlist = &playlist;
        let st = playing();
        let mut ui = PlayerUi::with_font(None);

        ui.s.toggle_drawer(1.0);
        let view = R::new(600.0, 188.0, 300.0, 120.0);
        ui.s.pl_view = (view, 0.0);
        let r0 = R::new(606.0, 188.0, 288.0, 40.0);
        let r1 = R::new(606.0, 228.0, 288.0, 40.0);
        let r2 = R::new(606.0, 268.0, 288.0, 40.0);
        ui.s.dr_rows = vec![
            (Id::Row(G_LIST, 0), r0),
            (Id::Row(G_LIST, 1), r1),
            (Id::Row(G_LIST, 2), r2),
        ];
        ui.s.hits = vec![
            Hit { r: R::new(600.0, 100.0, 300.0, 220.0), id: Id::DrawerBg, focus: false },
            Hit { r: r0, id: Id::Row(G_LIST, 0), focus: false },
            Hit { r: r1, id: Id::Row(G_LIST, 1), focus: false },
            Hit { r: r2, id: Id::Row(G_LIST, 2), focus: false },
        ];

        // Start dragging row 0 downward past the 5 px threshold.
        ui.event(UiEvent::MouseDown { x: 700.0, y: 208.0, button: MouseButton::Left, mods: Modifiers::NONE }, &st, &d, 1.1);
        ui.event(UiEvent::MouseMove { x: 700.0, y: 288.0 }, &st, &d, 1.2);
        assert!(ui.s.pl_drag.as_ref().map(|dr| dr.active && dr.to == 2).unwrap_or(false));

        // Esc cancels the drag while keeping the playlist popup open.
        let out = key(&mut ui, 0x1B, 0x01, &st, &d, 1.3);
        assert!(ui.s.pl_drag.is_none());
        assert!(ui.s.drawer_open());
        assert!(!out.iter().any(|c| matches!(c, Command::PlaylistMove { .. })), "{out:?}");

        // Releasing the mouse afterwards sends neither PlaylistMove nor PlayPlaylistIndex.
        let out = ui.event(UiEvent::MouseUp { x: 700.0, y: 288.0, button: MouseButton::Left, mods: Modifiers::NONE }, &st, &d, 1.4);
        assert!(!out.iter().any(|c| matches!(c, Command::PlaylistMove { .. } | Command::PlayPlaylistIndex { .. })), "{out:?}");
    }

    #[test]
    fn subtitle_slot_switch_routes_select_delay_and_add_dialog() {
        let (s, k) = (Settings::default(), Keymap::default_keymap());
        let d = data(&s, &k, 1);
        let mut st = playing();
        st.subtitle_tracks = vec![
            SubtitleTrack { id: 1, title: "Persian".into(), lang: Some("fa".into()), external: true, external_path: Some("a.fa.srt".into()), selected: true, selected_top: false, codec: None },
            SubtitleTrack { id: 2, title: "English".into(), lang: Some("en".into()), external: true, external_path: Some("a.en.srt".into()), selected: false, selected_top: false, codec: None },
        ];
        let mut ui = PlayerUi::with_font(None);

        let click_id = |ui: &mut PlayerUi, id: Id, now: f64| -> Vec<Command> {
            let r = R::new(100.0, 100.0, 80.0, 32.0);
            ui.s.hits = vec![
                Hit { r: R::new(50.0, 50.0, 300.0, 300.0), id: Id::PopupBg, focus: false },
                Hit { r, id, focus: false },
            ];
            let mut out = ui.event(UiEvent::MouseDown { x: r.cx(), y: r.cy(), button: MouseButton::Left, mods: Modifiers::NONE }, &st, &d, now);
            out.extend(ui.event(UiEvent::MouseUp { x: r.cx(), y: r.cy(), button: MouseButton::Left, mods: Modifiers::NONE }, &st, &d, now + 0.05));
            out
        };

        // Default slot is Bottom.
        ui.s.toggle_popup(PopKind::Av, None, 1.0);
        assert!(click_id(&mut ui, Id::Row(G_SUB, 2), 1.1).contains(&Command::SelectSubIn { slot: SubSlot::Bottom, id: Some(2) }));
        assert!(click_id(&mut ui, Id::DelayPlus, 1.2).contains(&Command::AdjustSubDelayIn { slot: SubSlot::Bottom, delta: 0.1 }));
        assert!(click_id(&mut ui, Id::DelayMinus, 1.3).contains(&Command::AdjustSubDelayIn { slot: SubSlot::Bottom, delta: -0.1 }));
        assert!(click_id(&mut ui, Id::DelayReset, 1.4).contains(&Command::SetSubDelayIn { slot: SubSlot::Bottom, seconds: 0.0 }));
        // Index n_sub + 1 (3) is "Add subtitle file...".
        assert!(click_id(&mut ui, Id::SubFile, 1.5).contains(&Command::AddSubDialogIn { slot: SubSlot::Bottom }));

        // Switch to Top via Id::SlotSeg(1).
        ui.s.toggle_popup(PopKind::Av, None, 2.0);
        let _ = click_id(&mut ui, Id::SlotSeg(1), 2.1);
        assert_eq!(ui.s.sub_slot, SubSlot::Top);
        assert!(click_id(&mut ui, Id::Row(G_SUB, 1), 2.2).contains(&Command::SelectSubIn { slot: SubSlot::Top, id: Some(1) }));
        assert!(click_id(&mut ui, Id::Row(G_SUB, 0), 2.3).contains(&Command::SelectSubIn { slot: SubSlot::Top, id: None }));
        assert!(click_id(&mut ui, Id::DelayPlus, 2.4).contains(&Command::AdjustSubDelayIn { slot: SubSlot::Top, delta: 0.1 }));
        assert!(click_id(&mut ui, Id::DelayMinus, 2.5).contains(&Command::AdjustSubDelayIn { slot: SubSlot::Top, delta: -0.1 }));
        assert!(click_id(&mut ui, Id::DelayReset, 2.6).contains(&Command::SetSubDelayIn { slot: SubSlot::Top, seconds: 0.0 }));
        assert!(click_id(&mut ui, Id::SubFile, 2.7).contains(&Command::AddSubDialogIn { slot: SubSlot::Top }));

        // Switch back to Bottom via Id::SlotSeg(0).
        ui.s.toggle_popup(PopKind::Av, None, 3.0);
        let _ = click_id(&mut ui, Id::SlotSeg(0), 3.1);
        assert_eq!(ui.s.sub_slot, SubSlot::Bottom);
    }

    #[test]
    fn narrow_more_popup_playlist_row_opens_playlist() {
        let (s, k) = (Settings::default(), Keymap::default_keymap());
        let d = data(&s, &k, 1);
        let st = playing();
        let mut ui = PlayerUi::with_font(None);

        ui.s.toggle_popup(PopKind::More, None, 1.0);
        let r = R::new(200.0, 150.0, 200.0, 36.0);
        ui.s.hits = vec![
            Hit { r: R::new(190.0, 140.0, 220.0, 120.0), id: Id::PopupBg, focus: false },
            Hit { r, id: Id::Row(G_MORE, 3), focus: false },
        ];
        ui.event(UiEvent::MouseDown { x: r.cx(), y: r.cy(), button: MouseButton::Left, mods: Modifiers::NONE }, &st, &d, 1.1);
        ui.event(UiEvent::MouseUp { x: r.cx(), y: r.cy(), button: MouseButton::Left, mods: Modifiers::NONE }, &st, &d, 1.15);
        assert!(ui.s.pop.is_none() && ui.s.drawer_open());
    }
    #[test]
    fn update_button_opens_the_card_and_it_never_opens_by_itself() {
        let (s, k) = (Settings::default(), Keymap::default_keymap());
        let mut d = data(&s, &k, 1);
        let offer = crate::ui_api::UpdateView { phase: crate::ui_api::UpdatePhase::Available, version: "1.1.0".into(), ..Default::default() };
        let mut st = playing();
        st.paused = true;
        let mut ui = PlayerUi::with_font(None);
        d.update = &offer;
        ui.event(UiEvent::Tick, &st, &d, 1.0);
        ui.s.sync_update(&d, 1.0);
        assert!(!ui.s.upd_open);
        let mut out = Vec::new();
        ui.s.activate(Id::UpdBtn, &st, &d, 2.0, &mut out);
        assert!(ui.s.upd_open && out.is_empty());
        // Update keeps the card open and sends the command; Later only closes the card.
        ui.s.activate(Id::UpdGo, &st, &d, 2.5, &mut out);
        assert!(ui.s.upd_open && out == vec![Command::UpdateInstall]);
        ui.s.activate(Id::UpdLater, &st, &d, 3.0, &mut out);
        assert!(!ui.s.upd_open && out.len() == 1);
        // Esc closes it, Settings and the playlist close it, and so does the end of the offer.
        ui.s.activate(Id::UpdBtn, &st, &d, 4.0, &mut out);
        key(&mut ui, 0x1B, 0x01, &st, &d, 4.5);
        assert!(!ui.s.upd_open);
        for other in [Id::Gear, Id::ListBtn] {
            ui.s.activate(Id::UpdBtn, &st, &d, 5.0, &mut out);
            ui.s.activate(other, &st, &d, 5.5, &mut out);
            assert!(!ui.s.upd_open);
        }
        ui.s.activate(Id::UpdBtn, &st, &d, 6.0, &mut out);
        assert!(ui.s.upd_open && !ui.s.sheet_open);
        let none = crate::ui_api::UpdateView::default();
        d.update = &none;
        ui.s.sync_update(&d, 7.0);
        assert!(!ui.s.upd_open);
    }

    #[test]
    fn seekbar_single_click_sends_one_exact_seek_without_pausing_or_double_seeking() {
        let (s, k) = (Settings::default(), Keymap::default_keymap());
        let d = data(&s, &k, 1);
        let st = playing(); // duration = 100.0, paused = false
        let mut ui = PlayerUi::with_font(None);

        let bar = R::new(100.0, 500.0, 400.0, 20.0);
        ui.s.seek_geom = Some((100.0, 500.0, 510.0));
        ui.s.hits = vec![Hit { r: bar, id: Id::Seek, focus: false }];

        // Single click at 50% (x = 300): must emit ONLY ONE Exact seek and NO pause/keyframe.
        let keep = |cmds: Vec<Command>| -> Vec<Command> {
            cmds.into_iter().filter(|c| !matches!(c, Command::SetSubMargin { .. })).collect()
        };
        let down = keep(ui.event(
            UiEvent::MouseDown { x: 300.0, y: 510.0, button: MouseButton::Left, mods: Modifiers::NONE },
            &st,
            &d,
            1.0,
        ));
        assert_eq!(down, vec![Command::SeekAbs { seconds: 50.0, mode: SeekMode::Exact }]);

        // Tiny 2px hand jitter on release must NOT trigger a drag or second seek.
        let mv = keep(ui.event(UiEvent::MouseMove { x: 302.0, y: 510.0 }, &st, &d, 1.04));
        assert!(mv.is_empty());
        let up = keep(ui.event(
            UiEvent::MouseUp { x: 302.0, y: 510.0, button: MouseButton::Left, mods: Modifiers::NONE },
            &st,
            &d,
            1.06,
        ));
        assert!(up.is_empty());

        // Real drag (> 4px) pauses, scrubs with Keyframe, then finishes with Exact + resume.
        let d2 = keep(ui.event(
            UiEvent::MouseDown { x: 200.0, y: 510.0, button: MouseButton::Left, mods: Modifiers::NONE },
            &st,
            &d,
            2.0,
        ));
        assert_eq!(d2, vec![Command::SeekAbs { seconds: 25.0, mode: SeekMode::Exact }]);
        let m2 = keep(ui.event(UiEvent::MouseMove { x: 300.0, y: 510.0 }, &st, &d, 2.08));
        assert_eq!(
            m2,
            vec![
                Command::SetPaused { paused: true },
                Command::SeekAbs { seconds: 50.0, mode: SeekMode::Keyframe },
            ]
        );
        let u2 = keep(ui.event(
            UiEvent::MouseUp { x: 400.0, y: 510.0, button: MouseButton::Left, mods: Modifiers::NONE },
            &st,
            &d,
            2.15,
        ));
        assert_eq!(
            u2,
            vec![
                Command::SeekAbs { seconds: 75.0, mode: SeekMode::Exact },
                Command::SetPaused { paused: false },
            ]
        );
    }
}
