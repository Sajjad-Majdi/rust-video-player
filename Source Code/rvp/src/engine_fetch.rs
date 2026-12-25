//! First-install video engine fetcher (`RustVideoPlayer.exe --ensure-engine [--silent]`).
//!
//! Keeps every release installer small (~700 KB) by downloading the shared `libmpv-2.dll`
//! package (`rvp-engine-YYYYMMDD.exe`) only when missing or outdated. On updates where
//! `libmpv-2.dll` already matches the expected SHA-256, exits 0 immediately with no UI
//! and no network calls.

use std::env;
use std::ffi::{c_void, OsStr};
use std::fs::{self, File};
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect,
    GetMonitorInfoW, InvalidateRect, MonitorFromRect, SelectObject, SetBkMode, SetTextColor,
    UpdateWindow, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DT_LEFT, DT_NOPREFIX,
    DT_RIGHT, DT_SINGLELINE, DT_VCENTER, FF_SWISS, FW_NORMAL, FW_SEMIBOLD, HGDIOBJ, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PROOF_QUALITY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    GetDpiForSystem, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowLongPtrW, LoadCursorW, LoadIconW, MessageBoxW, PostMessageW, PostQuitMessage,
    RegisterClassExW, SendMessageW, SetWindowLongPtrW, ShowWindow, TranslateMessage,
    BS_PUSHBUTTON, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HMENU, IDCANCEL, IDRETRY, IDC_ARROW,
    MB_ICONWARNING, MB_RETRYCANCEL, MSG, SW_SHOW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP,
    WM_CLOSE, WM_COMMAND, WM_CREATE, WM_DESTROY, WM_PAINT, WM_SETFONT, WNDCLASSEXW, WS_CAPTION,
    WS_CHILD, WS_CLIPCHILDREN, WS_MINIMIZEBOX, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};

use crate::subs::net::{self, NetError};
use crate::update::{self, Sha256Hasher};

const DEFAULT_PKG_NAME: &str = "rvp-engine-20261210.exe";
const DEFAULT_DLL_SHA256: &str = "0cdea144d82472c0fa7b74e6184d30cbea123d2bcad9f4f8dec9bded4fccb62a";
const DEFAULT_PKG_SHA256: &str = "f5c6cc7b137840620079047fc05d1ab93bc9dbc378363fa107603e2ce8aeff0b";
const DEFAULT_PKG_SIZE: u64 = 34_150_214;

const WORKER_ENGINE_BASE: &str = "https://rvp-subs.ource--ode.workers.dev/v1/engine/";
const GITHUB_ENGINE_BASE: &str =
    "https://github.com/Sajjad-Majdi/rust-video-player/releases/download/engine-v1/";

pub const ENGINE_URL_ENV: &str = "RVP_ENGINE_URL";

const ENGINE_MAX_BYTES: u64 = 150 * 1024 * 1024;
const ENGINE_TIMEOUT: Duration = Duration::from_secs(900);
const ENGINE_RECV_TIMEOUT_MS: i32 = 30_000;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const WM_APP_PROGRESS: u32 = WM_APP + 1;
const WM_APP_DONE: u32 = WM_APP + 2;
const BTN_CANCEL_ID: usize = 101;
const WINDOW_CLASS: &str = "RPlayerEngineFetchWindow";

fn pkg_name() -> &'static str {
    option_env!("RVP_ENGINE_NAME")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_PKG_NAME)
}

fn expected_dll_sha256() -> &'static str {
    option_env!("RVP_ENGINE_DLL_SHA256")
        .map(str::trim)
        .filter(|s| s.len() == 64)
        .unwrap_or(DEFAULT_DLL_SHA256)
}

fn expected_pkg_sha256() -> &'static str {
    option_env!("RVP_ENGINE_PKG_SHA256")
        .map(str::trim)
        .filter(|s| s.len() == 64)
        .unwrap_or(DEFAULT_PKG_SHA256)
}

fn expected_pkg_size() -> u64 {
    option_env!("RVP_ENGINE_PKG_SIZE")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_PKG_SIZE)
}

#[derive(Debug, Clone)]
enum FetchPhase {
    Connecting,
    Downloading { done: u64, total: u64 },
    Verifying,
    Extracting,
    Canceling,
}

#[derive(Debug)]
enum FetchError {
    Cancelled,
    Failed(String),
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Entry point for `RustVideoPlayer.exe --ensure-engine [--silent]`.
/// Returns 0 if `libmpv-2.dll` is ready, non-zero on cancel or failure.
pub fn run(silent: bool) -> i32 {
    let Some(install_dir) = env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
    else {
        return 2;
    };

    if engine_ready(&install_dir) {
        return 0;
    }

    if silent {
        let cancel = AtomicBool::new(false);
        return match download_and_extract(&install_dir, &cancel, |_| {}) {
            Ok(()) => 0,
            Err(_) => 1,
        };
    }

    run_with_progress_ui(&install_dir)
}

fn engine_ready(install_dir: &Path) -> bool {
    let dll = install_dir.join("libmpv-2.dll");
    if !dll.is_file() {
        return false;
    }
    update::sha256_file(&dll)
        .is_some_and(|got| got.eq_ignore_ascii_case(expected_dll_sha256()))
}

fn resolve_urls(override_env: Option<&str>) -> (Vec<String>, bool) {
    if let Some(raw) = override_env.map(str::trim).filter(|s| !s.is_empty()) {
        return (vec![raw.to_string()], true);
    }
    let name = pkg_name();
    (
        vec![
            format!("{WORKER_ENGINE_BASE}{name}"),
            format!("{GITHUB_ENGINE_BASE}{name}"),
        ],
        false,
    )
}

fn strip_trailing_sep(path: &Path) -> String {
    let s = path.to_string_lossy();
    let trimmed = s.trim_end_matches(['\\', '/']);
    if trimmed.ends_with(':') {
        format!("{trimmed}\\")
    } else if trimmed.is_empty() {
        s.into_owned()
    } else {
        trimmed.to_string()
    }
}

fn download_and_extract<F>(
    install_dir: &Path,
    cancel: &AtomicBool,
    mut on_phase: F,
) -> Result<(), FetchError>
where
    F: FnMut(FetchPhase),
{
    // A test variable: read in debug and test builds only.
    let override_url = env::var(ENGINE_URL_ENV)
        .ok()
        .filter(|_| cfg!(any(test, debug_assertions)));
    let (urls, allow_local_http) = resolve_urls(override_url.as_deref());
    let tmp_path = env::temp_dir().join(format!("rvp-engine-{}.exe", std::process::id()));
    let _cleanup = TempFileGuard(tmp_path.clone());

    let want_size = expected_pkg_size();
    let want_pkg_sha = expected_pkg_sha256();
    let mut last_err = "Could not download the video engine.".to_string();
    let mut downloaded = false;

    for url in &urls {
        if cancel.load(Ordering::Relaxed) {
            return Err(FetchError::Cancelled);
        }
        on_phase(FetchPhase::Connecting);
        let _ = fs::remove_file(&tmp_path);
        match download_one(
            url,
            &tmp_path,
            want_size,
            want_pkg_sha,
            allow_local_http,
            cancel,
            &mut on_phase,
        ) {
            Ok(()) => {
                downloaded = true;
                break;
            }
            Err(FetchError::Cancelled) => return Err(FetchError::Cancelled),
            Err(FetchError::Failed(msg)) => {
                last_err = msg;
                let _ = fs::remove_file(&tmp_path);
            }
        }
    }

    if !downloaded {
        return Err(FetchError::Failed(last_err));
    }

    if cancel.load(Ordering::Relaxed) {
        return Err(FetchError::Cancelled);
    }

    on_phase(FetchPhase::Extracting);
    let dir_arg = strip_trailing_sep(install_dir);
    let mut cmd = ProcessCommand::new(&tmp_path);
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.arg("/S");
    // NSIS requires `/D=<path>` to be the final unquoted argument even when `<path>` contains spaces.
    cmd.raw_arg(format!("/D={dir_arg}"));
    let status = cmd
        .status()
        .map_err(|_| FetchError::Failed("Could not launch the engine extractor.".into()))?;
    if !status.success() {
        return Err(FetchError::Failed(
            "The engine extractor did not complete successfully.".into(),
        ));
    }

    if !engine_ready(install_dir) {
        return Err(FetchError::Failed(
            "The extracted video engine failed verification.".into(),
        ));
    }

    Ok(())
}

fn download_one<F>(
    url: &str,
    dest: &Path,
    want_size: u64,
    want_sha256: &str,
    allow_local_http: bool,
    cancel: &AtomicBool,
    on_phase: &mut F,
) -> Result<(), FetchError>
where
    F: FnMut(FetchPhase),
{
    let mut file = File::create(dest)
        .map_err(|_| FetchError::Failed("Could not create temporary download file.".into()))?;
    let mut hasher = Sha256Hasher::new()
        .map_err(|_| FetchError::Failed("Could not initialize file verification.".into()))?;
    let mut head = [0u8; 2];
    let mut head_len = 0usize;
    let mut last_report = Instant::now() - Duration::from_secs(1);

    let res = net::get_stream(
        url,
        &[],
        cancel,
        allow_local_http,
        true,
        ENGINE_MAX_BYTES,
        ENGINE_TIMEOUT,
        ENGINE_RECV_TIMEOUT_MS,
        |chunk, done, header_total| {
            if head_len < 2 {
                let take = (2 - head_len).min(chunk.len());
                head[head_len..head_len + take].copy_from_slice(&chunk[..take]);
                head_len += take;
            }
            file.write_all(chunk).map_err(|_| NetError::Io)?;
            hasher.update(chunk).map_err(|_| NetError::Io)?;

            let total = if header_total > 0 { header_total } else { want_size };
            if last_report.elapsed() >= Duration::from_millis(50) || (total > 0 && done >= total) {
                last_report = Instant::now();
                on_phase(FetchPhase::Downloading { done, total });
            }
            Ok(())
        },
    );

    let resp = match res {
        Ok(r) => r,
        Err(NetError::Cancelled) => return Err(FetchError::Cancelled),
        Err(NetError::Timeout) => {
            return Err(FetchError::Failed(
                "The video engine download timed out.".into(),
            ));
        }
        Err(_) => {
            return Err(FetchError::Failed(
                "Could not reach the video engine download server.".into(),
            ));
        }
    };

    if resp.status != 200 {
        return Err(FetchError::Failed(format!(
            "Download server returned HTTP {}.",
            resp.status
        )));
    }

    let _ = file.flush();
    drop(file);

    on_phase(FetchPhase::Verifying);

    if want_size > 0 && resp.bytes_written != want_size {
        return Err(FetchError::Failed(
            "The video engine download was incomplete.".into(),
        ));
    }
    if head_len < 2 || head != *b"MZ" {
        return Err(FetchError::Failed(
            "The downloaded engine package is not valid.".into(),
        ));
    }

    let got_hash = hasher
        .finish_hex()
        .map_err(|_| FetchError::Failed("Could not verify the engine package.".into()))?;
    if !got_hash.eq_ignore_ascii_case(want_sha256) {
        return Err(FetchError::Failed(
            "The downloaded engine package failed verification.".into(),
        ));
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Native dark Win32/GDI progress dialog (shown only during interactive install)
// ---------------------------------------------------------------------------

struct UiShared {
    phase: FetchPhase,
    result: Option<Result<(), FetchError>>,
}

struct WindowState {
    install_dir: PathBuf,
    shared: Arc<Mutex<UiShared>>,
    cancel: Arc<AtomicBool>,
    cancel_btn: HWND,
    dpi: i32,
    exit_code: i32,
}

fn spawn_worker(hwnd: HWND, install_dir: PathBuf, shared: Arc<Mutex<UiShared>>, cancel: Arc<AtomicBool>) {
    let hwnd_raw = hwnd.0 as isize;
    let _ = thread::Builder::new()
        .name("rvp-engine-dl".into())
        .spawn(move || {
            let shared_cb = Arc::clone(&shared);
            let res = download_and_extract(&install_dir, &cancel, move |phase| {
                if let Ok(mut st) = shared_cb.lock() {
                    st.phase = phase;
                }
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(hwnd_raw as *mut c_void)),
                        WM_APP_PROGRESS,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            });
            if let Ok(mut st) = shared.lock() {
                st.result = Some(res);
            }
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(hwnd_raw as *mut c_void)),
                    WM_APP_DONE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        });
}

fn run_with_progress_ui(install_dir: &Path) -> i32 {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let hinst: HINSTANCE = unsafe { GetModuleHandleW(PCWSTR::null()) }
        .map(HINSTANCE::from)
        .unwrap_or_default();

    let class_w = to_wide_null(WINDOW_CLASS);
    let icon = unsafe { LoadIconW(Some(hinst), PCWSTR(1usize as *const u16)) }.unwrap_or_default();
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default();

    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinst,
        hIcon: icon,
        hIconSm: icon,
        hCursor: cursor,
        lpszClassName: PCWSTR(class_w.as_ptr()),
        ..Default::default()
    };
    unsafe {
        RegisterClassExW(&wc);
    }

    let dpi = unsafe { GetDpiForSystem() }.max(96) as i32;
    let w = scale_px(450, dpi);
    let h = scale_px(172, dpi);

    let (x, y) = centered_pos(w, h);
    let title_w = to_wide_null("RPlayer");

    let state = Box::new(WindowState {
        install_dir: install_dir.to_path_buf(),
        shared: Arc::new(Mutex::new(UiShared {
            phase: FetchPhase::Connecting,
            result: None,
        })),
        cancel: Arc::new(AtomicBool::new(false)),
        cancel_btn: HWND::default(),
        dpi,
        exit_code: 1,
    });
    let state_ptr = Box::into_raw(state);

    let hwnd = match unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN,
            x,
            y,
            w,
            h,
            None,
            None,
            Some(hinst),
            Some(state_ptr.cast()),
        )
    } {
        Ok(h) => h,
        Err(_) => {
            unsafe {
                drop(Box::from_raw(state_ptr));
            }
            return 1;
        }
    };

    // Enable Windows 10/11 dark title bar to match RPlayer's look.
    let dark: i32 = 1;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        );
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = UpdateWindow(hwnd);
    }

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    let exit_code = unsafe { (*state_ptr).exit_code };
    unsafe {
        drop(Box::from_raw(state_ptr));
    }
    exit_code
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CREATE => {
            let cs = &*(lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW);
            let state_ptr = cs.lpCreateParams as *mut WindowState;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
            let st = &mut *state_ptr;

            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let pad = scale_px(20, st.dpi);
            let bw = scale_px(88, st.dpi);
            let bh = scale_px(28, st.dpi);
            let bx = (rc.right - pad - bw).max(pad);
            let by = (rc.bottom - scale_px(16, st.dpi) - bh).max(pad);

            let btn_cls = to_wide_null("BUTTON");
            let btn_txt = to_wide_null("Cancel");
            if let Ok(btn) = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(btn_cls.as_ptr()),
                PCWSTR(btn_txt.as_ptr()),
                WINDOW_STYLE(
                    WS_CHILD.0 | WS_VISIBLE.0 | WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                ),
                bx,
                by,
                bw,
                bh,
                Some(hwnd),
                Some(HMENU(BTN_CANCEL_ID as *mut c_void)),
                None,
                None,
            ) {
                st.cancel_btn = btn;
                let font = make_font(scale_px(13, st.dpi), FW_NORMAL.0 as i32);
                SendMessageW(
                    btn,
                    WM_SETFONT,
                    Some(WPARAM(font.0 as usize)),
                    Some(LPARAM(1)),
                );
            }

            spawn_worker(
                hwnd,
                st.install_dir.clone(),
                Arc::clone(&st.shared),
                Arc::clone(&st.cancel),
            );
            LRESULT(0)
        }
        WM_COMMAND => {
            if (wparam.0 & 0xFFFF) == BTN_CANCEL_ID {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState;
                if !ptr.is_null() {
                    let st = &mut *ptr;
                    st.cancel.store(true, Ordering::Relaxed);
                    if !st.cancel_btn.0.is_null() {
                        let _ = EnableWindow(st.cancel_btn, false);
                    }
                    if let Ok(mut sh) = st.shared.lock() {
                        sh.phase = FetchPhase::Canceling;
                    }
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_APP_PROGRESS => {
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_APP_DONE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                let outcome = st.shared.lock().ok().and_then(|mut s| s.result.take());
                match outcome {
                    Some(Ok(())) => {
                        st.exit_code = 0;
                        let _ = DestroyWindow(hwnd);
                    }
                    Some(Err(FetchError::Cancelled)) => {
                        st.exit_code = 1;
                        let _ = DestroyWindow(hwnd);
                    }
                    Some(Err(FetchError::Failed(reason))) => {
                        let text = format!(
                            "Could not download the RPlayer video engine.\n\n{reason}\n\nCheck your internet connection and try again."
                        );
                        let text_w = to_wide_null(&text);
                        let cap_w = to_wide_null("RPlayer");
                        let ans = MessageBoxW(
                            Some(hwnd),
                            PCWSTR(text_w.as_ptr()),
                            PCWSTR(cap_w.as_ptr()),
                            MB_RETRYCANCEL | MB_ICONWARNING,
                        );
                        if ans == IDRETRY {
                            st.cancel.store(false, Ordering::Relaxed);
                            if !st.cancel_btn.0.is_null() {
                                let _ = EnableWindow(st.cancel_btn, true);
                            }
                            if let Ok(mut sh) = st.shared.lock() {
                                sh.phase = FetchPhase::Connecting;
                            }
                            let _ = InvalidateRect(Some(hwnd), None, false);
                            spawn_worker(
                                hwnd,
                                st.install_dir.clone(),
                                Arc::clone(&st.shared),
                                Arc::clone(&st.cancel),
                            );
                        } else {
                            let _ = ans == IDCANCEL;
                            st.exit_code = 1;
                            let _ = DestroyWindow(hwnd);
                        }
                    }
                    None => {
                        st.exit_code = 1;
                        let _ = DestroyWindow(hwnd);
                    }
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState;
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !ptr.is_null() {
                paint_dialog(hwnd, hdc, &*ptr);
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_CLOSE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                st.cancel.store(true, Ordering::Relaxed);
                if !st.cancel_btn.0.is_null() {
                    let _ = EnableWindow(st.cancel_btn, false);
                }
                if let Ok(mut sh) = st.shared.lock() {
                    sh.phase = FetchPhase::Canceling;
                }
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn paint_dialog(
    hwnd: HWND,
    hdc: windows::Win32::Graphics::Gdi::HDC,
    st: &WindowState,
) {
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);

    let bg = CreateSolidBrush(rgb(20, 22, 27));
    FillRect(hdc, &rc, bg);
    let _ = DeleteObject(HGDIOBJ(bg.0));

    let phase = st
        .shared
        .lock()
        .map(|s| s.phase.clone())
        .unwrap_or(FetchPhase::Connecting);

    let (headline, detail, frac) = match phase {
        FetchPhase::Connecting => ("Downloading video engine...", "Connecting...".to_string(), 0.0f32),
        FetchPhase::Downloading { done, total } => {
            let pct = if total > 0 {
                (done as f32 / total as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let det = if total > 0 {
                format!(
                    "{} / {} MB  ({}%)",
                    format_mb(done),
                    format_mb(total),
                    (pct * 100.0).round() as u32
                )
            } else {
                format!("{} MB", format_mb(done))
            };
            ("Downloading video engine (one-time)...", det, pct)
        }
        FetchPhase::Verifying => ("Verifying video engine...", "100%".to_string(), 1.0),
        FetchPhase::Extracting => ("Installing video engine...", "Almost done...".to_string(), 1.0),
        FetchPhase::Canceling => ("Canceling...", String::new(), 0.0),
    };

    let pad = scale_px(20, st.dpi);
    let _ = SetBkMode(hdc, TRANSPARENT);

    let title_font = make_font(scale_px(15, st.dpi), FW_SEMIBOLD.0 as i32);
    let old_font = SelectObject(hdc, HGDIOBJ(title_font.0));
    SetTextColor(hdc, rgb(236, 240, 248));
    let mut head_rc = RECT {
        left: pad,
        top: scale_px(18, st.dpi),
        right: rc.right - pad,
        bottom: scale_px(42, st.dpi),
    };
    let mut head_w = to_wide_null(headline);
    DrawTextW(hdc, &mut head_w, &mut head_rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);

    let sub_font = make_font(scale_px(12, st.dpi), FW_NORMAL.0 as i32);
    SelectObject(hdc, HGDIOBJ(sub_font.0));
    SetTextColor(hdc, rgb(164, 174, 192));
    let mut sub_rc = RECT {
        left: pad,
        top: scale_px(44, st.dpi),
        right: rc.right - pad,
        bottom: scale_px(64, st.dpi),
    };
    let mut sub_w = to_wide_null("Only downloaded once; future updates stay tiny.");
    DrawTextW(hdc, &mut sub_w, &mut sub_rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);

    if !detail.is_empty() {
        let mut det_rc = RECT {
            left: pad,
            top: scale_px(88, st.dpi),
            right: rc.right - pad - scale_px(100, st.dpi),
            bottom: scale_px(116, st.dpi),
        };
        let mut det_w = to_wide_null(&detail);
        SetTextColor(hdc, rgb(206, 214, 228));
        DrawTextW(hdc, &mut det_w, &mut det_rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    }

    let _ = DT_RIGHT;
    SelectObject(hdc, old_font);
    let _ = DeleteObject(HGDIOBJ(title_font.0));
    let _ = DeleteObject(HGDIOBJ(sub_font.0));

    // Progress track + fill
    let bar_top = scale_px(70, st.dpi);
    let bar_h = scale_px(8, st.dpi);
    let track_rc = RECT {
        left: pad,
        top: bar_top,
        right: rc.right - pad,
        bottom: bar_top + bar_h,
    };
    let track_br = CreateSolidBrush(rgb(42, 46, 56));
    FillRect(hdc, &track_rc, track_br);
    let _ = DeleteObject(HGDIOBJ(track_br.0));

    let fill_w = (((track_rc.right - track_rc.left) as f32) * frac).round() as i32;
    if fill_w > 0 {
        let fill_rc = RECT {
            left: track_rc.left,
            top: track_rc.top,
            right: (track_rc.left + fill_w).min(track_rc.right),
            bottom: track_rc.bottom,
        };
        let fill_br = CreateSolidBrush(rgb(108, 152, 245));
        FillRect(hdc, &fill_rc, fill_br);
        let _ = DeleteObject(HGDIOBJ(fill_br.0));
    }
}

unsafe fn make_font(height: i32, weight: i32) -> windows::Win32::Graphics::Gdi::HFONT {
    let face = to_wide_null("Segoe UI");
    CreateFontW(
        -height,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        DEFAULT_CHARSET,
        OUT_DEFAULT_PRECIS,
        CLIP_DEFAULT_PRECIS,
        PROOF_QUALITY,
        (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
        PCWSTR(face.as_ptr()),
    )
}

fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

fn scale_px(v: i32, dpi: i32) -> i32 {
    ((v * dpi) + 48) / 96
}

fn centered_pos(w: i32, h: i32) -> (i32, i32) {
    let origin = RECT {
        left: 0,
        top: 0,
        right: 1,
        bottom: 1,
    };
    let mon = unsafe { MonitorFromRect(&origin, MONITOR_DEFAULTTONEAREST) };
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let work = if unsafe { GetMonitorInfoW(mon, &mut mi).as_bool() } {
        mi.rcWork
    } else {
        RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        }
    };
    let x = work.left + (work.right - work.left - w) / 2;
    let y = work.top + (work.bottom - work.top - h) / 2;
    (x, y)
}

fn format_mb(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    format!("{mb:.1}")
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_default_and_override_urls() {
        let (urls, local) = resolve_urls(None);
        assert!(!local);
        assert_eq!(urls.len(), 2);
        assert!(urls[0].starts_with(WORKER_ENGINE_BASE));
        assert!(urls[1].starts_with(GITHUB_ENGINE_BASE));

        let (urls2, local2) = resolve_urls(Some("  http://127.0.0.1:9000/engine.exe "));
        assert!(local2);
        assert_eq!(urls2, vec!["http://127.0.0.1:9000/engine.exe"]);
    }

    #[test]
    fn strips_trailing_separator_for_nsis_d_arg() {
        assert_eq!(
            strip_trailing_sep(Path::new(r"C:\Users\Me\Programs\Rust Video Player\")),
            r"C:\Users\Me\Programs\Rust Video Player"
        );
        assert_eq!(strip_trailing_sep(Path::new(r"C:\")), r"C:\");
    }

    #[test]
    fn formats_megabytes_cleanly() {
        assert_eq!(format_mb(34_150_214), "32.6");
        assert_eq!(format_mb(0), "0.0");
    }
}
