//! Windows System Media Transport Controls (SMTC) via `ISystemMediaTransportControlsInterop::GetForWindow`.
//!
//! Runs lazily on a dedicated MTA worker thread after the first file starts playing, so startup is
//! unaffected and WinRT / COM calls never block the UI thread. WinRT callbacks forward actions back
//! to the window via `PostMessageW`.

use std::collections::VecDeque;
use std::env;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use rust_video_player::CoverArt;
use windows::core::{factory, Ref, HSTRING};
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, PlaybackPositionChangeRequestedEventArgs,
    SystemMediaTransportControls, SystemMediaTransportControlsButton,
    SystemMediaTransportControlsButtonPressedEventArgs,
    SystemMediaTransportControlsTimelineProperties,
};
use windows::Storage::Streams::{
    DataWriter, InMemoryRandomAccessStream, RandomAccessStreamReference,
};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

const THUMB_MAX_SIDE: u32 = 256;
const TIMELINE_THROTTLE_SECS: f64 = 1.5;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SmtcAction {
    Play,
    Pause,
    Next,
    Prev,
    Stop,
    Seek(f64),
}

#[derive(Clone)]
pub struct SmtcUpdate {
    pub music: bool,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub cover: Option<Arc<CoverArt>>,
    pub playing: bool,
    pub has_next: bool,
    pub has_prev: bool,
    pub position: f64,
    pub duration: f64,
}

enum SmtcMsg {
    Update(SmtcUpdate),
    Clear,
    Shutdown,
}

#[derive(Default, PartialEq)]
struct SentMeta {
    music: bool,
    title: String,
    artist: String,
    album: String,
    cover_id: u64,
    playing: bool,
    has_next: bool,
    has_prev: bool,
    duration_ms: i64,
}

/// Host-side handle to the lazy SMTC worker thread.
pub struct SmtcService {
    hwnd_raw: isize,
    notify_msg: u32,
    allowed: bool,
    active: Arc<AtomicBool>,
    actions: Arc<Mutex<VecDeque<SmtcAction>>>,
    tx: Option<mpsc::Sender<SmtcMsg>>,
    worker: Option<JoinHandle<()>>,
    last_sent: Option<SentMeta>,
    last_timeline_at: Option<Instant>,
    last_timeline_pos: f64,
}

impl SmtcService {
    /// Create a lightweight handle without touching WinRT.
    /// Disabled during hidden runs unless `RVP_SMTC` is explicitly set (e.g. `RVP_SMTC=1`).
    pub fn new(hwnd: HWND, notify_msg: u32, hidden: bool) -> Self {
        let allowed = !hidden || env_truthy("RVP_SMTC");
        Self {
            hwnd_raw: hwnd.0 as isize,
            notify_msg,
            allowed,
            active: Arc::new(AtomicBool::new(false)),
            actions: Arc::new(Mutex::new(VecDeque::new())),
            tx: None,
            worker: None,
            last_sent: None,
            last_timeline_at: None,
            last_timeline_pos: -1.0,
        }
    }

    /// True while SMTC is active and handling Windows media keys (so `WM_APPCOMMAND` will not double-fire).
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    /// Push playback state and metadata to SMTC (spawns the worker lazily once the first file plays).
    pub fn sync(&mut self, upd: SmtcUpdate, force_timeline: bool) {
        if !self.allowed {
            return;
        }
        if self.tx.is_none() {
            if !upd.playing {
                return;
            }
            self.start_worker();
        }
        let Some(ref tx) = self.tx else {
            return;
        };

        let meta = SentMeta {
            music: upd.music,
            title: upd.title.clone(),
            artist: upd.artist.clone(),
            album: upd.album.clone(),
            cover_id: upd.cover.as_ref().map(|c| c.id).unwrap_or(0),
            playing: upd.playing,
            has_next: upd.has_next,
            has_prev: upd.has_prev,
            duration_ms: (upd.duration.max(0.0) * 1000.0).round() as i64,
        };
        let meta_changed = self.last_sent.as_ref() != Some(&meta);
        let now = Instant::now();
        let timeline_due = upd.duration > 0.0
            && (force_timeline
                || meta_changed
                || self.last_timeline_at.is_none_or(|t| {
                    t.elapsed().as_secs_f64() >= TIMELINE_THROTTLE_SECS
                        && (upd.position - self.last_timeline_pos).abs() >= 0.4
                }));

        if !meta_changed && !timeline_due {
            return;
        }

        self.last_sent = Some(meta);
        if timeline_due {
            self.last_timeline_at = Some(now);
            self.last_timeline_pos = upd.position;
        }
        let _ = tx.send(SmtcMsg::Update(upd));
    }

    /// Clear SMTC display and disable controls when the file is closed.
    pub fn clear(&mut self) {
        self.last_sent = None;
        self.last_timeline_at = None;
        self.last_timeline_pos = -1.0;
        self.active.store(false, Ordering::Release);
        if let Some(ref tx) = self.tx {
            let _ = tx.send(SmtcMsg::Clear);
        }
    }

    pub fn drain_actions(&self) -> Vec<SmtcAction> {
        let mut g = match self.actions.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        g.drain(..).collect()
    }

    /// Cleanly detach WinRT handlers, clear SMTC, and join the worker thread at exit.
    pub fn shutdown(&mut self) {
        self.active.store(false, Ordering::Release);
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(SmtcMsg::Shutdown);
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }

    fn start_worker(&mut self) {
        let (tx, rx) = mpsc::channel::<SmtcMsg>();
        let hwnd_raw = self.hwnd_raw;
        let notify_msg = self.notify_msg;
        let active = Arc::clone(&self.active);
        let actions = Arc::clone(&self.actions);

        match thread::Builder::new()
            .name("rvp-smtc".into())
            .spawn(move || {
                smtc_worker_loop(hwnd_raw, notify_msg, active, actions, rx);
            }) {
            Ok(h) => {
                self.tx = Some(tx);
                self.worker = Some(h);
            }
            Err(_) => {
                self.allowed = false;
            }
        }
    }
}

impl Drop for SmtcService {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn env_truthy(name: &str) -> bool {
    env::var(name).ok().is_some_and(|v| {
        let t = v.trim();
        !t.is_empty() && t != "0" && !t.eq_ignore_ascii_case("false")
    })
}

fn push_action(
    actions: &Arc<Mutex<VecDeque<SmtcAction>>>,
    hwnd_raw: isize,
    notify_msg: u32,
    action: SmtcAction,
) {
    {
        let mut g = match actions.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        g.push_back(action);
    }
    if hwnd_raw != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(hwnd_raw as *mut c_void)),
                notify_msg,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

fn smtc_worker_loop(
    hwnd_raw: isize,
    notify_msg: u32,
    active: Arc<AtomicBool>,
    actions: Arc<Mutex<VecDeque<SmtcAction>>>,
    rx: mpsc::Receiver<SmtcMsg>,
) {
    let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
    if !com_ok {
        return;
    }

    run_smtc_session(hwnd_raw, notify_msg, &active, &actions, rx);
    active.store(false, Ordering::Release);

    unsafe {
        CoUninitialize();
    }
}

fn run_smtc_session(
    hwnd_raw: isize,
    notify_msg: u32,
    active: &Arc<AtomicBool>,
    actions: &Arc<Mutex<VecDeque<SmtcAction>>>,
    rx: mpsc::Receiver<SmtcMsg>,
) {
    let Ok(interop) =
        factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()
    else {
        return;
    };
    let Ok(smtc) =
        (unsafe { interop.GetForWindow::<SystemMediaTransportControls>(HWND(hwnd_raw as *mut c_void)) })
    else {
        return;
    };

    let act_btn = Arc::clone(actions);
    let btn_handler = TypedEventHandler::<
        SystemMediaTransportControls,
        SystemMediaTransportControlsButtonPressedEventArgs,
    >::new(move |_sender: Ref<'_, SystemMediaTransportControls>, args: Ref<'_, SystemMediaTransportControlsButtonPressedEventArgs>| {
        if let Some(args) = args.as_ref() {
            if let Ok(btn) = args.Button() {
                let action = match btn {
                    SystemMediaTransportControlsButton::Play => Some(SmtcAction::Play),
                    SystemMediaTransportControlsButton::Pause => Some(SmtcAction::Pause),
                    SystemMediaTransportControlsButton::Next => Some(SmtcAction::Next),
                    SystemMediaTransportControlsButton::Previous => Some(SmtcAction::Prev),
                    SystemMediaTransportControlsButton::Stop => Some(SmtcAction::Stop),
                    _ => None,
                };
                if let Some(a) = action {
                    push_action(&act_btn, hwnd_raw, notify_msg, a);
                }
            }
        }
        Ok(())
    });
    let btn_token = smtc.ButtonPressed(&btn_handler).ok();

    let act_seek = Arc::clone(actions);
    let seek_handler = TypedEventHandler::<
        SystemMediaTransportControls,
        PlaybackPositionChangeRequestedEventArgs,
    >::new(move |_sender: Ref<'_, SystemMediaTransportControls>, args: Ref<'_, PlaybackPositionChangeRequestedEventArgs>| {
        if let Some(args) = args.as_ref() {
            if let Ok(ts) = args.RequestedPlaybackPosition() {
                let secs = (ts.Duration as f64 / 10_000_000.0).max(0.0);
                if secs.is_finite() {
                    push_action(&act_seek, hwnd_raw, notify_msg, SmtcAction::Seek(secs));
                }
            }
        }
        Ok(())
    });
    let seek_token = smtc.PlaybackPositionChangeRequested(&seek_handler).ok();

    let mut is_enabled = false;
    let mut last_display_key: Option<(bool, String, String, String, u64)> = None;
    let mut last_cover_id: u64 = 0;

    while let Ok(first) = rx.recv() {
        // Coalesce bursty updates so we always apply the latest state.
        let mut msg = first;
        while let Ok(newer) = rx.try_recv() {
            match newer {
                SmtcMsg::Shutdown => {
                    msg = SmtcMsg::Shutdown;
                    break;
                }
                other => msg = other,
            }
        }

        match msg {
            SmtcMsg::Shutdown => break,
            SmtcMsg::Clear => {
                active.store(false, Ordering::Release);
                clear_smtc(&smtc);
                is_enabled = false;
                last_display_key = None;
                last_cover_id = 0;
            }
            SmtcMsg::Update(u) => {
                if !is_enabled {
                    let _ = smtc.SetIsEnabled(true);
                    let _ = smtc.SetIsPlayEnabled(true);
                    let _ = smtc.SetIsPauseEnabled(true);
                    let _ = smtc.SetIsStopEnabled(true);
                    is_enabled = true;
                }
                active.store(true, Ordering::Release);
                let _ = smtc.SetIsNextEnabled(u.has_next);
                let _ = smtc.SetIsPreviousEnabled(u.has_prev);
                let status = if u.playing {
                    MediaPlaybackStatus::Playing
                } else {
                    MediaPlaybackStatus::Paused
                };
                let _ = smtc.SetPlaybackStatus(status);

                let cover_id = u.cover.as_ref().map(|c| c.id).unwrap_or(0);
                let display_key = (
                    u.music,
                    u.title.clone(),
                    u.artist.clone(),
                    u.album.clone(),
                    cover_id,
                );
                if last_display_key.as_ref() != Some(&display_key) {
                    if let Ok(updater) = smtc.DisplayUpdater() {
                        // Song fields must not stay on a film.
                        if last_display_key.as_ref().is_some_and(|k| k.0 != u.music) {
                            let _ = updater.ClearAll();
                            last_cover_id = 0;
                        }
                        if u.music {
                            let _ = updater.SetType(MediaPlaybackType::Music);
                            if let Ok(props) = updater.MusicProperties() {
                                let _ = props.SetTitle(&HSTRING::from(&u.title));
                                let _ = props.SetArtist(&HSTRING::from(&u.artist));
                                let _ = props.SetAlbumTitle(&HSTRING::from(&u.album));
                            }
                            if cover_id != last_cover_id {
                                match u.cover.as_deref() {
                                    Some(art) => {
                                        if let Some(thumb) = make_thumbnail_ref(art) {
                                            let _ = updater.SetThumbnail(&thumb);
                                        }
                                    }
                                    None => {
                                        let _ = updater.SetThumbnail(None);
                                    }
                                }
                                last_cover_id = cover_id;
                            }
                        } else {
                            let _ = updater.SetType(MediaPlaybackType::Video);
                            if let Ok(props) = updater.VideoProperties() {
                                let _ = props.SetTitle(&HSTRING::from(&u.title));
                            }
                            if last_cover_id != 0 {
                                let _ = updater.SetThumbnail(None);
                                last_cover_id = 0;
                            }
                        }
                        let _ = updater.Update();
                    }
                    last_display_key = Some(display_key);
                }

                if u.duration.is_finite() && u.duration > 0.0 {
                    if let Ok(tl) = SystemMediaTransportControlsTimelineProperties::new() {
                        let pos = u.position.clamp(0.0, u.duration);
                        let _ = tl.SetStartTime(secs_to_timespan(0.0));
                        let _ = tl.SetMinSeekTime(secs_to_timespan(0.0));
                        let _ = tl.SetEndTime(secs_to_timespan(u.duration));
                        let _ = tl.SetMaxSeekTime(secs_to_timespan(u.duration));
                        let _ = tl.SetPosition(secs_to_timespan(pos));
                        let _ = smtc.UpdateTimelineProperties(&tl);
                    }
                }
            }
        }
    }

    if let Some(tok) = btn_token {
        let _ = smtc.RemoveButtonPressed(tok);
    }
    if let Some(tok) = seek_token {
        let _ = smtc.RemovePlaybackPositionChangeRequested(tok);
    }
    clear_smtc(&smtc);
}

fn clear_smtc(smtc: &SystemMediaTransportControls) {
    let _ = smtc.SetPlaybackStatus(MediaPlaybackStatus::Closed);
    if let Ok(updater) = smtc.DisplayUpdater() {
        let _ = updater.ClearAll();
        let _ = updater.Update();
    }
    let _ = smtc.SetIsEnabled(false);
}

fn secs_to_timespan(secs: f64) -> TimeSpan {
    let ticks = if secs.is_finite() && secs > 0.0 {
        (secs * 10_000_000.0).min(i64::MAX as f64) as i64
    } else {
        0
    };
    TimeSpan { Duration: ticks }
}

/// Build an in-memory 24-bit BMP stream (<= 256 px longest side) for the Windows media flyout thumbnail.
fn make_thumbnail_ref(art: &CoverArt) -> Option<RandomAccessStreamReference> {
    let bmp = encode_cover_bmp24(art, THUMB_MAX_SIDE)?;
    let stream = InMemoryRandomAccessStream::new().ok()?;
    let writer = DataWriter::CreateDataWriter(&stream).ok()?;
    writer.WriteBytes(&bmp).ok()?;
    writer.StoreAsync().ok()?.get().ok()?;
    writer.FlushAsync().ok()?.get().ok()?;
    let _ = writer.DetachStream();
    stream.Seek(0).ok()?;
    RandomAccessStreamReference::CreateFromStream(&stream).ok()
}

/// Downsample premultiplied BGRA cover art to <= `max_side` and encode a bottom-up 24-bit BGR BMP.
fn encode_cover_bmp24(art: &CoverArt, max_side: u32) -> Option<Vec<u8>> {
    let sw = art.width as usize;
    let sh = art.height as usize;
    if sw == 0 || sh == 0 || art.bgra.len() < sw.checked_mul(sh)?.checked_mul(4)? {
        return None;
    }
    let (dw, dh) = if art.width > max_side || art.height > max_side {
        if art.width >= art.height {
            let nh = ((art.height as u64 * max_side as u64 + (art.width as u64 / 2))
                / art.width as u64)
                .clamp(1, max_side as u64) as usize;
            (max_side as usize, nh)
        } else {
            let nw = ((art.width as u64 * max_side as u64 + (art.height as u64 / 2))
                / art.height as u64)
                .clamp(1, max_side as u64) as usize;
            (nw, max_side as usize)
        }
    } else {
        (sw, sh)
    };

    let row_stride = (dw * 3 + 3) & !3;
    let pixel_bytes = row_stride * dh;
    let file_size = 54 + pixel_bytes;
    let mut out = vec![0u8; file_size];

    // BITMAPFILEHEADER (14 bytes)
    out[0] = b'B';
    out[1] = b'M';
    out[2..6].copy_from_slice(&(file_size as u32).to_le_bytes());
    out[10..14].copy_from_slice(&54u32.to_le_bytes());

    // BITMAPINFOHEADER (40 bytes)
    out[14..18].copy_from_slice(&40u32.to_le_bytes());
    out[18..22].copy_from_slice(&(dw as i32).to_le_bytes());
    out[22..26].copy_from_slice(&(dh as i32).to_le_bytes());
    out[26..28].copy_from_slice(&1u16.to_le_bytes());
    out[28..30].copy_from_slice(&24u16.to_le_bytes());
    out[34..38].copy_from_slice(&(pixel_bytes as u32).to_le_bytes());

    // Bottom-up 24-bit BGR pixel rows (nearest-box sample from PBGRA, composited on black).
    for y in 0..dh {
        let sy = (y * sh) / dh;
        let dst_row = 54 + (dh - 1 - y) * row_stride;
        let src_row = sy * sw * 4;
        for x in 0..dw {
            let sx = (x * sw) / dw;
            let si = src_row + sx * 4;
            let di = dst_row + x * 3;
            out[di] = art.bgra[si];
            out[di + 1] = art.bgra[si + 1];
            out[di + 2] = art.bgra[si + 2];
        }
    }
    Some(out)
}
