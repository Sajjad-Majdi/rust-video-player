//! One window for films and one for music, each its own process; never two of the same kind.

use std::env;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetPropW, GetWindowThreadProcessId, IsIconic, PostMessageW, SendMessageTimeoutW, SendMessageW, SetForegroundWindow, SetPropW, ShowWindow, SMTO_ABORTIFHUNG,
    SW_RESTORE, WM_COPYDATA,
};

use crate::app::{COPYDATA_OFFER_SOUND, COPYDATA_OPEN_PATH, MAIN_WINDOW_CLASS};

/// For tests: a name of its own keeps a run apart from the player of the user.
const INSTANCE_ENV: &str = "RVP_INSTANCE";
const KIND_PROP: PCWSTR = w!("RVP.Kind");

/// False in hidden and pipe tests: such a run stays alone and plays both kinds in one window.
static JOINED: AtomicBool = AtomicBool::new(false);
static LOCK: AtomicIsize = AtomicIsize::new(0);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn test_name() -> Option<String> {
    env::var(INSTANCE_ENV).ok().filter(|v| !v.is_empty())
}

/// A test run with `RVP_INSTANCE` takes part although it has a pipe.
pub fn join(isolated: bool) -> bool {
    let on = !isolated || test_name().is_some();
    JOINED.store(on, Ordering::Relaxed);
    on
}

pub fn joined() -> bool {
    JOINED.load(Ordering::Relaxed)
}

/// Makes this process the one of that kind and gives the other kind free. False when one runs already.
pub fn claim(music: bool) -> bool {
    let name = format!(
        r"Local\RustVideoPlayer.SingleInstance.{}v1{}",
        if music { "Music." } else { "" },
        test_name().map(|n| format!(".{n}")).unwrap_or_default()
    );
    let name = wide(&name);
    unsafe {
        let Ok(h) = CreateMutexW(None, false, PCWSTR(name.as_ptr())) else { return false };
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(h);
            return false;
        }
        let old = LOCK.swap(h.0 as isize, Ordering::Relaxed);
        if old != 0 {
            let _ = CloseHandle(HANDLE(old as *mut _));
        }
    }
    true
}

pub fn mark(hwnd: HWND, music: bool) {
    unsafe {
        let _ = SetPropW(hwnd, KIND_PROP, Some(HANDLE(if music { 2 } else { 1 } as *mut _)));
    }
}

/// The window of that kind. Windows of versions before 1.4 carry no mark and count as film windows.
pub fn find(music: bool) -> Option<HWND> {
    let class = wide(MAIN_WINDOW_CLASS);
    let mut at: Option<HWND> = None;
    for _ in 0..16 {
        let h = unsafe { FindWindowExW(None, at, PCWSTR(class.as_ptr()), PCWSTR::null()) }.ok().filter(|h| !h.0.is_null())?;
        if (unsafe { GetPropW(h, KIND_PROP) }.0 as usize == 2) == music {
            return Some(h);
        }
        at = Some(h);
    }
    None
}

fn send_path(hwnd: HWND, what: usize, path: &Path) -> bool {
    // A relative path would be resolved against the other process's folder.
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let text = abs.to_string_lossy();
    let cds = COPYDATASTRUCT { dwData: what, cbData: text.len() as u32, lpData: text.as_ptr() as *mut _ };
    let lp = LPARAM(&cds as *const COPYDATASTRUCT as isize);
    unsafe {
        if what == COPYDATA_OPEN_PATH {
            return SendMessageW(hwnd, WM_COPYDATA, Some(WPARAM(0)), Some(lp)).0 != 0;
        }
        let mut taken = 0usize;
        SendMessageTimeoutW(hwnd, WM_COPYDATA, WPARAM(0), lp, SMTO_ABORTIFHUNG, 1000, Some(&mut taken));
        taken == 1
    }
}

/// `Film.fa.mka` opened while `Film.mkv` is open in the film window is its sound track, not a song.
pub fn film_takes_sound(path: &Path) -> bool {
    find(false).is_some_and(|h| send_path(h, COPYDATA_OFFER_SOUND, path))
}

/// Another process has that kind already: bring its window forward and let it open the file.
pub fn hand_off(path: Option<&Path>, music: bool) {
    // It may own the lock but not have its window yet (two quick opens): wait up to ~3 s.
    let Some(hwnd) = (0..30).find_map(|i| {
        if i > 0 {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        find(music)
    }) else {
        return;
    };
    // This (new) process holds the foreground right, so it brings the old window forward.
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
    }
    if let Some(p) = path {
        send_path(hwnd, COPYDATA_OPEN_PATH, p);
    }
}

/// The file is for the window of the other kind. The new process goes there, or becomes it.
pub fn open_elsewhere(path: &Path) {
    let Ok(exe) = env::current_exe() else { return };
    let mut cmd = std::process::Command::new(exe);
    cmd.arg(path);
    if let Ok(pipe) = env::var(crate::pipe::PIPE_ENV) {
        cmd.env(crate::pipe::PIPE_ENV, format!("{pipe}-2"));
    }
    let _ = cmd.spawn();
}

/// Tells the window of the other process something, without waiting for it.
pub fn post_to_other(msg: u32) {
    if !joined() {
        return;
    }
    for h in [false, true].into_iter().filter_map(find) {
        let mut pid = 0;
        unsafe {
            GetWindowThreadProcessId(h, Some(&mut pid));
            if pid != std::process::id() {
                let _ = PostMessageW(Some(h), msg, WPARAM(0), LPARAM(0));
            }
        }
    }
}
