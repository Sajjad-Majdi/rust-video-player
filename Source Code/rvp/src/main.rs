#![windows_subsystem = "windows"]

pub use rust_video_player::core;

mod app;
mod engine;
mod engine_fetch;
mod music;
mod pipe;
mod registry;
mod smtc;
mod subs;
mod touchpad;
mod ui;
mod ui_api;
mod ui_host;
mod update;

use std::env;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::process;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, LPARAM, WPARAM,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, IsIconic, SendMessageW, SetForegroundWindow, ShowWindow, SW_RESTORE, WM_COPYDATA,
};

const SINGLE_INSTANCE_MUTEX: &str = r"Local\RustVideoPlayer.SingleInstance.v1";

fn make_ui() -> Box<dyn ui_api::Ui> {
    Box::new(ui::PlayerUi::new())
}

struct CliArgs {
    register: bool,
    unregister: bool,
    ensure_engine: bool,
    silent: bool,
    hidden: bool,
    after_update: bool,
    path: Option<PathBuf>,
}

fn parse_cli() -> CliArgs {
    let mut args = CliArgs {
        register: false,
        unregister: false,
        ensure_engine: false,
        silent: false,
        hidden: false,
        after_update: false,
        path: None,
    };

    for raw in env::args_os().skip(1) {
        if let Some(s) = raw.to_str() {
            match s {
                "--register" => {
                    args.register = true;
                    continue;
                }
                "--unregister" => {
                    args.unregister = true;
                    continue;
                }
                "--ensure-engine" => {
                    args.ensure_engine = true;
                    continue;
                }
                "--silent" => {
                    args.silent = true;
                    continue;
                }
                "--hidden" => {
                    args.hidden = true;
                    continue;
                }
                "--after-update" => {
                    args.after_update = true;
                    continue;
                }
                _ => {}
            }
        }
        if args.path.is_none() {
            args.path = Some(PathBuf::from(raw));
        }
    }
    args
}

struct InstanceGuard(HANDLE);

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn try_acquire_single_instance() -> Option<InstanceGuard> {
    let wide = to_wide_null(SINGLE_INSTANCE_MUTEX);
    let handle = unsafe { CreateMutexW(None, false, PCWSTR(wide.as_ptr())) }.ok()?;
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe {
            let _ = CloseHandle(handle);
        }
        None
    } else {
        Some(InstanceGuard(handle))
    }
}

fn handoff_to_running_instance(path: Option<&PathBuf>) {
    let class_w = to_wide_null(app::MAIN_WINDOW_CLASS);
    // The first instance may own the mutex but not have its window yet (two quick opens): wait up to ~3 s.
    let mut existing = None;
    for _ in 0..30 {
        if let Ok(h) = unsafe { FindWindowW(PCWSTR(class_w.as_ptr()), PCWSTR::null()) } {
            if !h.0.is_null() {
                existing = Some(h);
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let Some(existing) = existing else {
        return;
    };
    // This (new) process holds the foreground right, so it brings the old window forward.
    unsafe {
        if IsIconic(existing).as_bool() {
            let _ = ShowWindow(existing, SW_RESTORE);
        }
        let _ = SetForegroundWindow(existing);
    }
    if let Some(p) = path {
        // A relative path would be resolved against the other process's folder.
        let abs = std::path::absolute(p).unwrap_or_else(|_| p.clone());
        let utf8 = abs.to_string_lossy();
        let bytes = utf8.as_bytes();
        let cds = COPYDATASTRUCT {
            dwData: app::COPYDATA_OPEN_PATH,
            cbData: bytes.len() as u32,
            lpData: bytes.as_ptr() as *mut std::ffi::c_void,
        };
        unsafe {
            SendMessageW(
                existing,
                WM_COPYDATA,
                Some(WPARAM(0)),
                Some(LPARAM(&cds as *const COPYDATASTRUCT as isize)),
            );
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn main() {
    let cli = parse_cli();

    if cli.register {
        let code = if registry::register().is_ok() { 0 } else { 1 };
        process::exit(code);
    }
    if cli.unregister {
        let code = if registry::unregister().is_ok() { 0 } else { 1 };
        process::exit(code);
    }
    if cli.ensure_engine {
        process::exit(engine_fetch::run(cli.silent));
    }

    // Isolated test runs (`--hidden` or `RVP_PIPE`) bypass the global single-instance lock.
    let isolated_test = cli.hidden || env::var_os(pipe::PIPE_ENV).is_some_and(|v| !v.is_empty());
    let _instance_guard = if isolated_test {
        None
    } else {
        let mut guard = try_acquire_single_instance();
        if guard.is_none() && cli.after_update {
            // Briefly wait if the old process is still tearing down right after an update.
            for _ in 0..40 {
                std::thread::sleep(std::time::Duration::from_millis(50));
                guard = try_acquire_single_instance();
                if guard.is_some() {
                    break;
                }
            }
        }
        match guard {
            Some(g) => Some(g),
            None => {
                handoff_to_running_instance(cli.path.as_ref());
                process::exit(0);
            }
        }
    };

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    // Start loading libmpv-2.dll in parallel with window creation and D3D11/D2D UiHost init.
    let mpv_api_rx = {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let _ = std::thread::Builder::new()
            .name("rvp-mpv-dll".into())
            .spawn(move || {
                let _ = tx.send(engine::ffi::MpvApi::load_default());
            });
        rx
    };

    // OLE drag and drop is registered after the window shows.
    let exit_code = app::run(cli.path, cli.hidden, cli.after_update, make_ui(), mpv_api_rx);
    app::finish_disk_writes();
    process::exit(exit_code);
}
