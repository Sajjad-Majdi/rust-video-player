//! Our button on the taskbar: Previous / Play / Next under its preview, the wheel over it as volume, and an identity
//! of its own for the music window. Everything that talks to Explorer runs on one thread of its own.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

use rust_video_player::PlayerState;
use windows::core::{w, GUID, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, PROPERTYKEY, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::{
    GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RIDEV_INPUTSINK, RIDEV_REMOVE, RID_INPUT,
    RIM_TYPEMOUSE,
};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::{
    ITaskbarList3, TaskbarList, THBF_DISABLED, THBF_ENABLED, THB_FLAGS, THB_ICON, THB_TOOLTIP, THUMBBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::app::WM_APP_TASKBAR_WHEEL;

pub const BTN_PREV: u32 = 1;
const BTN_PLAY: u32 = 2;
pub const BTN_NEXT: u32 = 3;

const MUSIC_APP_ID: &str = "com.sm.videoplayer.music";
const PKEY_APP_ID: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3), pid: 5 };

const MEDIA: u32 = 1;
const PLAYING: u32 = 2;
const PREV: u32 = 4;
const NEXT: u32 = 8;
const DARK: u32 = 16;

const WM_WAKE: u32 = WM_APP + 1;
/// The same, and the taskbar has a new button for us (start, or Explorer began again).
const WM_NEW_BUTTON: u32 = WM_APP + 2;
const LOOK_MS: u32 = 200;
/// Looks at the pointer until the place of our button is asked for again (buttons move).
const RECHECK: u32 = 5;

/// Sent by Windows when the taskbar button of a window exists.
pub fn button_created_msg() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarButtonCreated")) })
}

/// The music window has its own icon and its own place on the taskbar.
pub fn set_identity(hwnd: HWND, music: bool) {
    unsafe {
        if let Ok(store) = SHGetPropertyStoreForWindow::<IPropertyStore>(hwnd) {
            let id = if music { PROPVARIANT::from(MUSIC_APP_ID) } else { PROPVARIANT::default() };
            let _ = store.SetValue(&PKEY_APP_ID, &id);
            let _ = store.Commit();
        }
        let exe = GetModuleHandleW(PCWSTR::null()).unwrap_or_default();
        if let Ok(icon) = LoadIconW(Some(exe.into()), PCWSTR(if music { 3 } else { 1 } as _)) {
            for size in [ICON_BIG, ICON_SMALL] {
                SendMessageW(hwnd, WM_SETICON, Some(WPARAM(size as usize)), Some(LPARAM(icon.0 as isize)));
            }
        }
    }
}

/// The side of the UI thread: it only leaves the state there and wakes the thread.
#[derive(Default)]
pub struct Taskbar {
    state: Arc<AtomicU32>,
    worker: Option<Arc<AtomicU32>>,
}

impl Taskbar {
    pub fn button_created(&mut self, hwnd: HWND) {
        if self.worker.is_some() {
            self.post(WM_NEW_BUTTON);
            return;
        }
        let (tid, state, window) = (Arc::new(AtomicU32::new(0)), self.state.clone(), hwnd.0 as isize);
        self.worker = Some(tid.clone());
        let _ = std::thread::Builder::new().name("rvp-taskbar".into()).spawn(move || run(HWND(window as *mut _), state, tid));
    }

    pub fn sync(&mut self, st: &PlayerState, dark: bool) {
        let mut bits = if dark { DARK } else { 0 };
        for (on, bit) in [(st.has_media(), MEDIA), (st.is_playing(), PLAYING), (st.has_prev, PREV), (st.has_next, NEXT)] {
            if on {
                bits |= bit;
            }
        }
        if self.state.swap(bits, Ordering::SeqCst) != bits {
            self.post(WM_WAKE);
        }
    }

    fn post(&self, msg: u32) {
        // Not running yet (0): it reads the state itself when it starts.
        if let Some(tid) = self.worker.as_ref().map(|t| t.load(Ordering::SeqCst)).filter(|t| *t != 0) {
            unsafe {
                let _ = PostThreadMessageW(tid, msg, WPARAM(0), LPARAM(0));
            }
        }
    }
}

struct Worker {
    hwnd: HWND,
    /// Our own window for raw input.
    sink: HWND,
    list: Option<ITaskbarList3>,
    uia: Option<IUIAutomation>,
    added: bool,
    /// Previous, play, pause, next, for one size and colour.
    icons: Vec<HICON>,
    icon_key: (i32, bool),
    button: RECT,
    looks: u32,
    listening: bool,
    wheel: i32,
}

thread_local!(static WORKER: RefCell<Option<Worker>> = const { RefCell::new(None) });

fn with_worker(f: impl FnOnce(&mut Worker)) {
    // A call into Explorer can let other messages in: those are skipped.
    WORKER.with(|w| {
        if let Ok(mut w) = w.try_borrow_mut() {
            if let Some(w) = w.as_mut() {
                f(w);
            }
        }
    });
}

fn run(hwnd: HWND, state: Arc<AtomicU32>, tid: Arc<AtomicU32>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let exe = GetModuleHandleW(PCWSTR::null()).unwrap_or_default();
        let class = w!("RustVideoPlayerTaskbar");
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(sink_proc),
            hInstance: exe.into(),
            lpszClassName: class,
            ..Default::default()
        });
        let Ok(sink) = CreateWindowExW(WINDOW_EX_STYLE(0), class, w!(""), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(exe.into()), None) else {
            return;
        };
        let list = CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER).ok().filter(|l| l.HrInit().is_ok());
        let worker = Worker {
            hwnd,
            sink,
            list,
            uia: None,
            added: false,
            icons: Vec::new(),
            icon_key: (0, false),
            button: RECT::default(),
            looks: 0,
            listening: false,
            wheel: 0,
        };
        WORKER.with(|w| *w.borrow_mut() = Some(worker));
        tid.store(GetCurrentThreadId(), Ordering::SeqCst);
        let mut bits = state.load(Ordering::SeqCst);
        let mut timer = false;
        let mut fresh = true;
        let mut msg = MSG::default();
        loop {
            if fresh {
                fresh = false;
                with_worker(|w| w.show(bits));
                if timer != (bits & MEDIA != 0) {
                    timer = !timer;
                    if timer {
                        SetTimer(Some(sink), 1, LOOK_MS, None);
                    } else {
                        let _ = KillTimer(Some(sink), 1);
                        with_worker(|w| w.listen(false));
                    }
                }
            }
            if GetMessageW(&mut msg, None, 0, 0).0 <= 0 {
                return;
            }
            if msg.hwnd.0.is_null() && matches!(msg.message, WM_WAKE | WM_NEW_BUTTON) {
                if msg.message == WM_NEW_BUTTON {
                    with_worker(|w| w.added = false);
                }
                let now = state.load(Ordering::SeqCst);
                fresh = now != bits || msg.message == WM_NEW_BUTTON;
                bits = now;
                continue;
            }
            DispatchMessageW(&msg);
        }
    }
}

unsafe extern "system" fn sink_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER => with_worker(|w| w.look()),
        WM_INPUT => with_worker(|w| w.input(lparam)),
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

impl Worker {
    fn show(&mut self, bits: u32) {
        let Some(list) = self.list.clone() else { return };
        unsafe {
            let size = GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForWindow(self.hwnd).max(96)).max(16);
            let key = (size, bits & DARK != 0);
            let old = if self.icon_key != key {
                self.icon_key = key;
                std::mem::replace(&mut self.icons, (0..4).map(|g| glyph(g, size, key.1)).collect())
            } else {
                Vec::new()
            };
            let on = |bit: u32| bits & MEDIA != 0 && bits & bit != 0;
            let playing = on(PLAYING);
            let button = |id: u32, icon: usize, tip: &str, enabled: bool| {
                let mut b = THUMBBUTTON {
                    dwMask: THB_ICON | THB_TOOLTIP | THB_FLAGS,
                    iId: id,
                    hIcon: self.icons[icon],
                    dwFlags: if enabled { THBF_ENABLED } else { THBF_DISABLED },
                    ..Default::default()
                };
                let mut text = [0u16; 260];
                for (to, c) in text.iter_mut().zip(tip.encode_utf16()) {
                    *to = c;
                }
                b.szTip = text;
                b
            };
            let all = [
                button(BTN_PREV, 0, "Previous", on(PREV)),
                button(BTN_PLAY, if playing { 2 } else { 1 }, if playing { "Pause" } else { "Play" }, on(MEDIA)),
                button(BTN_NEXT, 3, "Next", on(NEXT)),
            ];
            if self.added {
                let _ = list.ThumbBarUpdateButtons(self.hwnd, &all);
            } else {
                self.added = list.ThumbBarAddButtons(self.hwnd, &all).is_ok();
            }
            for icon in old {
                let _ = DestroyIcon(icon);
            }
        }
    }

    /// Is the pointer over our button? Only then this thread hears the wheel.
    fn look(&mut self) {
        unsafe {
            let mut pt = POINT::default();
            if GetCursorPos(&mut pt).is_err() {
                return;
            }
            let root = GetAncestor(WindowFromPoint(pt), GA_ROOT);
            let mut name = [0u16; 40];
            let n = GetClassNameW(root, &mut name).max(0) as usize;
            if !matches!(String::from_utf16_lossy(&name[..n]).as_str(), "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") {
                self.looks = 0;
                self.button = RECT::default();
                self.listen(false);
                return;
            }
            if !self.has(pt) || self.looks == 0 {
                self.looks = RECHECK;
                self.button = self.find_button(pt).unwrap_or_default();
            }
            self.looks -= 1;
            self.listen(self.has(pt));
        }
    }

    fn has(&self, pt: POINT) -> bool {
        let b = self.button;
        pt.x >= b.left && pt.x < b.right && pt.y >= b.top && pt.y < b.bottom
    }

    /// The place of our button when `pt` is on it.
    unsafe fn find_button(&mut self, pt: POINT) -> Option<RECT> {
        if self.uia.is_none() {
            self.uia = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok();
        }
        let uia = self.uia.as_ref()?;
        let music = GetPropW(self.hwnd, w!("RVP.Kind")).0 as usize == 2;
        let mut title = [0u16; 512];
        let n = GetWindowTextW(self.hwnd, &mut title).max(0) as usize;
        let title = String::from_utf16_lossy(&title[..n]);
        let walker = uia.ControlViewWalker().ok()?;
        let mut el = uia.ElementFromPoint(pt).ok()?;
        for _ in 0..4 {
            let id = el.CurrentAutomationId().unwrap_or_default().to_string();
            let name = el.CurrentName().unwrap_or_default().to_string();
            if is_our_button(&id, &name, &title, music) {
                return el.CurrentBoundingRectangle().ok();
            }
            el = walker.GetParentElement(&el).ok()?;
        }
        None
    }

    fn listen(&mut self, on: bool) {
        if self.listening == on {
            return;
        }
        self.listening = on;
        self.wheel = 0;
        let mouse = RAWINPUTDEVICE {
            usUsagePage: 1,
            usUsage: 2,
            dwFlags: if on { RIDEV_INPUTSINK } else { RIDEV_REMOVE },
            hwndTarget: if on { self.sink } else { HWND::default() },
        };
        unsafe {
            let _ = RegisterRawInputDevices(&[mouse], std::mem::size_of::<RAWINPUTDEVICE>() as u32);
        }
    }

    fn input(&mut self, lparam: LPARAM) {
        unsafe {
            let mut raw = RAWINPUT::default();
            let mut size = std::mem::size_of::<RAWINPUT>() as u32;
            let head = std::mem::size_of::<RAWINPUTHEADER>() as u32;
            let got = GetRawInputData(HRAWINPUT(lparam.0 as *mut _), RID_INPUT, Some((&mut raw as *mut RAWINPUT).cast()), &mut size, head);
            if got == u32::MAX || raw.header.dwType != RIM_TYPEMOUSE.0 {
                return;
            }
            let m = raw.data.mouse.Anonymous.Anonymous;
            if m.usButtonFlags as u32 & RI_MOUSE_WHEEL == 0 {
                return;
            }
            // The pointer may have left since the last look.
            let mut pt = POINT::default();
            if GetCursorPos(&mut pt).is_err() || !self.has(pt) {
                return;
            }
            self.wheel += m.usButtonData as i16 as i32;
            let notches = self.wheel / 120;
            self.wheel -= notches * 120;
            if notches != 0 {
                let _ = PostMessageW(Some(self.hwnd), WM_APP_TASKBAR_WHEEL, WPARAM(notches as isize as usize), LPARAM(0));
            }
        }
    }
}

/// Windows 11 names a button by the window ("Film - 1 running window") and gives it the app id.
fn is_our_button(id: &str, name: &str, title: &str, music: bool) -> bool {
    let music_button = id.contains(MUSIC_APP_ID);
    if music || music_button {
        return music && music_button;
    }
    !title.is_empty() && name.starts_with(title)
}

/// White or dark shapes with soft edges: 0 previous, 1 play, 2 pause, 3 next.
fn glyph(kind: usize, size: i32, dark: bool) -> HICON {
    let inside = |x: f32, y: f32| {
        let play = |x: f32| x >= 0.0 && (y - 0.5).abs() <= 0.34 * (1.0 - x / 0.56);
        match kind {
            1 => play(x - 0.26),
            2 => (0.18..=0.82).contains(&y) && ((0.24..=0.42).contains(&x) || (0.58..=0.76).contains(&x)),
            _ => {
                let x = if kind == 0 { 1.0 - x } else { x };
                play(x - 0.18) || ((0.72..=0.84).contains(&x) && (0.18..=0.82).contains(&y))
            }
        }
    };
    let shade = if dark { 255u32 } else { 32 };
    let mut px = Vec::with_capacity((size * size) as usize);
    for y in 0..size {
        for x in 0..size {
            let at = |v: i32, i: i32| (v as f32 + (i as f32 + 0.5) / 8.0) / size as f32;
            let hits = (0..64).filter(|i| inside(at(x, i % 8), at(y, i / 8))).count() as u32;
            px.push((hits * 255 / 64) << 24 | shade << 16 | shade << 8 | shade);
        }
    }
    unsafe {
        let color = CreateBitmap(size, size, 1, 32, Some(px.as_ptr().cast()));
        let zeros = vec![0u8; (size * size) as usize];
        let mask = CreateBitmap(size, size, 1, 1, Some(zeros.as_ptr().cast()));
        let icon = CreateIconIndirect(&ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color }).unwrap_or_default();
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_window_knows_its_button() {
        let film = ("Appid: {6D809377}\\RPlayer\\RustVideoPlayer.exe", "Film - 1 running window");
        let song = ("Appid: com.sm.videoplayer.music", "Song - 1 running window");
        assert!(is_our_button(film.0, film.1, "Film", false));
        assert!(!is_our_button(film.0, film.1, "Song", true));
        assert!(is_our_button(song.0, song.1, "Song", true));
        assert!(!is_our_button(song.0, song.1, "Song", false));
        assert!(!is_our_button("", "Start", "", false));
    }
}
