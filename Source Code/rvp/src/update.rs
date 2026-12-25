//! Built-in updates with small (exe-only) and full installers.
//!
//! - Reads `MANIFEST_URL` (key `"vp"`), overridden by `RVP_UPDATE_URL` in debug and test builds only.
//! - A package is offered only with `size`, `sha256` and a `sig` by our key (sigcheck.rs, names `vp.small`/`vp.full`).
//! - The setup is saved in a randomly named folder and held against writing and deleting from the hash check until
//!   it has been started. An elevated app does not update.
//! - Local builds without compile-time `RVP_BUILD` stay `UpdatePhase::Off` and never touch the network
//!   (unless `RVP_UPDATE_URL` is set for tests).
//! - Background check runs 8 s after start and every 12 h on a single worker thread sleeping on a Condvar.
//! - Uses `subs::net` (WinHTTP) and Windows BCrypt SHA-256 (engine hashed only when a newer offer exists).

use std::collections::VecDeque;
use std::env;
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rust_video_player::core::paths::write_atomic;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Security::Cryptography::{
    BCryptCloseAlgorithmProvider, BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash,
    BCryptHashData, BCryptOpenAlgorithmProvider, BCRYPT_ALG_HANDLE, BCRYPT_HASH_HANDLE,
    BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS, BCRYPT_SHA256_ALGORITHM, BCryptGenRandom,
    BCRYPT_USE_SYSTEM_PREFERRED_RNG,
};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{
    GetTokenInformation, TokenElevationType, TokenElevationTypeFull, TOKEN_QUERY,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::subs::net::{self, NetError};
use crate::ui_api::{UpdatePhase, UpdateView};

pub const MANIFEST_URL: &str = "https://sajjad-majdi.ource--ode.workers.dev/dl/wintools.json";
pub const MANIFEST_KEY: &str = "vp";
pub const UPDATE_URL_ENV: &str = "RVP_UPDATE_URL";
pub const AFTER_UPDATE_FILE: &str = "after-update.json";
pub const UPDATE_DIR_NAME: &str = "update";

const INITIAL_BG_DELAY: Duration = Duration::from_secs(8);
const REPEAT_BG_INTERVAL: Duration = Duration::from_secs(12 * 3600);
const MANIFEST_MAX_BYTES: u64 = 2 * 1024 * 1024;
const PACKAGE_MAX_BYTES: u64 = 200 * 1024 * 1024;
const MANIFEST_TIMEOUT: Duration = Duration::from_secs(20);
const PACKAGE_TIMEOUT: Duration = Duration::from_secs(600);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Compile-time build number from `RVP_BUILD` (absent in local dev builds).
pub fn compiled_build() -> Option<u64> {
    option_env!("RVP_BUILD")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse::<u64>().ok())
}

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Persisted across the installer restart when started with `--after-update`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AfterUpdateState {
    pub path: Option<String>,
    pub position: f64,
    pub paused: bool,
    pub fullscreen: bool,
    pub rect: Option<[i32; 4]>,
}

/// One downloadable installer variant (`small` or `full`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageSpec {
    pub urls: Vec<String>,
    pub size: u64,
    pub sha256: String,
    pub is_small: bool,
}

/// Parsed manifest entry for `"vp"` before choosing `small` vs `full`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestEntry {
    pub version: String,
    pub build: u64,
    pub notes: Vec<String>,
    pub small: Option<(PackageSpec, String)>, // (pkg, expected engine sha256)
    pub full: Option<PackageSpec>,
    /// A package was left out because it is not signed with our key.
    pub unverified: bool,
}

/// Resolved update offer ready to display or download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateOffer {
    pub version: String,
    pub build: u64,
    pub notes: Vec<String>,
    pub pkg: PackageSpec,
}

#[derive(Debug)]
pub enum UpdateEvent {
    Offer(UpdateOffer),
    UpToDate,
    CheckFailed(String),
    Progress(f32),
    Downloaded(PathBuf),
    DownloadFailed(String),
}

enum WorkerMsg {
    ManualCheck,
    Download(UpdateOffer),
    Shutdown,
}

struct WorkerControl {
    queue: VecDeque<WorkerMsg>,
    shutdown: bool,
    busy: bool,
}

pub struct UpdateService {
    enabled: bool,
    events: Arc<Mutex<VecDeque<UpdateEvent>>>,
    control: Arc<(Mutex<WorkerControl>, Condvar)>,
    cancel_dl: Arc<AtomicBool>,
    active_offer: Option<UpdateOffer>,
    ready_installer: Option<PathBuf>,
}

impl UpdateService {
    pub fn new(hwnd: HWND, notify_msg: u32, data_dir: PathBuf) -> Self {
        let override_url = test_override_url();
        let build_opt = compiled_build();
        let enabled = build_opt.is_some() || override_url.is_some();

        let events = Arc::new(Mutex::new(VecDeque::new()));
        let control = Arc::new((
            Mutex::new(WorkerControl {
                queue: VecDeque::new(),
                shutdown: false,
                busy: false,
            }),
            Condvar::new(),
        ));
        let cancel_dl = Arc::new(AtomicBool::new(false));

        if enabled {
            let events_bg = Arc::clone(&events);
            let control_bg = Arc::clone(&control);
            let cancel_bg = Arc::clone(&cancel_dl);
            let dir_bg = data_dir.clone();
            let hwnd_raw = hwnd.0 as isize;
            let current_build = build_opt.unwrap_or(0);
            let _ = thread::Builder::new()
                .name("rvp-update".into())
                .spawn(move || {
                    worker_loop(
                        hwnd_raw,
                        notify_msg,
                        dir_bg,
                        current_build,
                        override_url,
                        events_bg,
                        control_bg,
                        cancel_bg,
                    );
                });
        }

        Self {
            enabled,
            events,
            control,
            cancel_dl,
            active_offer: None,
            ready_installer: None,
        }
    }

    pub fn initial_view(&self) -> UpdateView {
        UpdateView {
            phase: if self.enabled {
                UpdatePhase::Idle
            } else {
                UpdatePhase::Off
            },
            ..UpdateView::default()
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn active_offer(&self) -> Option<&UpdateOffer> {
        self.active_offer.as_ref()
    }

    pub fn set_active_offer(&mut self, offer: Option<UpdateOffer>) {
        self.active_offer = offer;
    }

    pub fn ready_installer(&self) -> Option<&Path> {
        self.ready_installer.as_deref()
    }

    pub fn set_ready_installer(&mut self, path: Option<PathBuf>) {
        self.ready_installer = path;
    }

    pub fn take_ready_installer(&mut self) -> Option<PathBuf> {
        self.ready_installer.take()
    }

    pub fn drain_events(&self) -> Vec<UpdateEvent> {
        let mut guard = match self.events.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.drain(..).collect()
    }

    pub fn request_check(&self) -> bool {
        if !self.enabled {
            return false;
        }
        let (lock, cvar) = &*self.control;
        let mut guard = match lock.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if guard.shutdown {
            return false;
        }
        guard.queue.push_back(WorkerMsg::ManualCheck);
        cvar.notify_one();
        true
    }

    pub fn request_download(&self, offer: UpdateOffer) -> bool {
        if !self.enabled {
            return false;
        }
        self.cancel_dl.store(false, Ordering::Relaxed);
        let (lock, cvar) = &*self.control;
        let mut guard = match lock.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if guard.shutdown {
            return false;
        }
        guard.queue.push_back(WorkerMsg::Download(offer));
        cvar.notify_one();
        true
    }

    pub fn shutdown(&self) {
        self.cancel_dl.store(true, Ordering::Relaxed);
        let (lock, cvar) = &*self.control;
        let mut guard = match lock.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.shutdown = true;
        guard.queue.push_back(WorkerMsg::Shutdown);
        cvar.notify_all();
    }
}

impl Drop for UpdateService {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Remove leftover installer downloads from `<data_dir>/update`.
pub fn clean_update_dir(data_dir: &Path) {
    let dir = data_dir.join(UPDATE_DIR_NAME);
    if !dir.exists() {
        return;
    }
    if fs::remove_dir_all(&dir).is_err() {
        // Best-effort per-file cleanup if one file is briefly locked by an exiting installer.
        if let Ok(rd) = fs::read_dir(&dir) {
            for entry in rd.flatten() {
                let _ = fs::remove_file(entry.path());
                let _ = fs::remove_dir_all(entry.path());
            }
        }
        let _ = fs::remove_dir(&dir);
    }
}

pub fn write_after_update(data_dir: &Path, state: &AfterUpdateState) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(state)
        .map_err(|_| "Could not save playback state for restart.".to_string())?;
    write_atomic(&data_dir.join(AFTER_UPDATE_FILE), &bytes)
        .map_err(|_| "Could not save playback state for restart.".to_string())
}

/// Read and immediately delete `<data_dir>/after-update.json`.
pub fn take_after_update(data_dir: &Path) -> Option<AfterUpdateState> {
    let path = data_dir.join(AFTER_UPDATE_FILE);
    let text = fs::read_to_string(&path).ok()?;
    let _ = fs::remove_file(&path);
    serde_json::from_str(&text).ok()
}

/// Launch the downloaded NSIS installer in silent update mode with no console window.
/// `reopen`: start the player again afterwards (not when the update runs because the window was closed).
pub fn spawn_installer(installer: &Path, hidden: bool, reopen: bool) -> Result<(), String> {
    let pid = std::process::id();
    let install_dir = env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));

    let mut cmd = ProcessCommand::new(installer);
    cmd.creation_flags(CREATE_NO_WINDOW);
    // Use raw_arg so NSIS `/D=<path>` is always last and unquoted (NSIS requirement).
    let mut raw = format!("/S /UPDATE /PID={pid}");
    if !reopen {
        raw.push_str(" /NORUN");
    }
    if hidden {
        raw.push_str(" /HIDDEN");
    }
    if let Some(dir) = install_dir {
        let dir_str = dir.to_string_lossy();
        let trimmed = dir_str
            .strip_prefix(r"\\?\")
            .unwrap_or(&dir_str);
        if !trimmed.is_empty() {
            raw.push_str(" /D=");
            raw.push_str(trimmed);
        }
    }
    cmd.raw_arg(&raw);
    // Only the file that passed the check, still held: no one could have changed it since.
    let mut lock = held();
    if !lock.as_ref().is_some_and(|(p, _)| p == installer) {
        return Err("The update could not be verified".to_string());
    }
    let started = cmd.spawn();
    *lock = None;
    started
        .map(|_| ())
        .map_err(|_| "Could not start the update installer.".to_string())
}

/// The downloaded setup, open so that others can only read it.
static HELD: Mutex<Option<(PathBuf, File)>> = Mutex::new(None);

fn held() -> std::sync::MutexGuard<'static, Option<(PathBuf, File)>> {
    HELD.lock().unwrap_or_else(|p| p.into_inner())
}

/// Open the setup so that no one can write, delete or rename it, then check its size and hash through that handle.
fn lock_checked(path: &Path, pkg: &PackageSpec) -> Option<File> {
    const FILE_SHARE_READ: u32 = 1;
    let mut f = fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(path).ok()?;
    let mut hasher = Sha256Hasher::new().ok()?;
    let mut buf = vec![0u8; 128 * 1024];
    let mut size = 0u64;
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        size += n as u64;
        hasher.update(&buf[..n]).ok()?;
    }
    (size == pkg.size && hasher.finish_hex().ok()?.eq_ignore_ascii_case(&pkg.sha256)).then_some(f)
}

/// A new folder with a random name under `base`.
fn new_update_dir(base: &Path) -> Option<PathBuf> {
    let mut b = [0u8; 16];
    if !unsafe { BCryptGenRandom(None, &mut b, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.is_ok() {
        return None;
    }
    fs::create_dir_all(base).ok()?;
    let dir = base.join(to_hex_lower(&b));
    fs::create_dir(&dir).ok()?;
    Some(dir)
}

/// The process has the rights of "Run as administrator" (and could also run without them).
fn elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut kind = 0i32;
        let mut got = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevationType,
            Some(&mut kind as *mut i32 as *mut c_void),
            4,
            &mut got,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && kind == TokenElevationTypeFull.0
    }
}

// ---------------------------------------------------------------------------
// Worker loop (sleeps on Condvar, zero idle polling)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn worker_loop(
    hwnd_raw: isize,
    notify_msg: u32,
    data_dir: PathBuf,
    current_build: u64,
    override_url: Option<String>,
    events: Arc<Mutex<VecDeque<UpdateEvent>>>,
    control: Arc<(Mutex<WorkerControl>, Condvar)>,
    cancel_dl: Arc<AtomicBool>,
) {
    let mut next_bg = Instant::now() + INITIAL_BG_DELAY;

    loop {
        let msg = {
            let (lock, cvar) = &*control;
            let mut guard = match lock.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            loop {
                if guard.shutdown {
                    return;
                }
                if let Some(m) = guard.queue.pop_front() {
                    guard.busy = true;
                    break Some(m);
                }
                let now = Instant::now();
                if now >= next_bg {
                    next_bg = now + REPEAT_BG_INTERVAL;
                    guard.busy = true;
                    break None; // background check due
                }
                let wait = next_bg.saturating_duration_since(now);
                let (g, _) = match cvar.wait_timeout(guard, wait) {
                    Ok(v) => v,
                    Err(p) => p.into_inner(),
                };
                guard = g;
            }
        };

        match msg {
            Some(WorkerMsg::Shutdown) => return,
            Some(WorkerMsg::ManualCheck) => {
                run_check(
                    true,
                    current_build,
                    override_url.as_deref(),
                    &cancel_dl,
                    &events,
                    hwnd_raw,
                    notify_msg,
                );
            }
            None => {
                run_check(
                    false,
                    current_build,
                    override_url.as_deref(),
                    &cancel_dl,
                    &events,
                    hwnd_raw,
                    notify_msg,
                );
            }
            Some(WorkerMsg::Download(offer)) => {
                let allow_local_http = override_url.as_deref().map(is_127_http).unwrap_or(false);
                run_download(
                    &offer,
                    &data_dir,
                    allow_local_http,
                    &cancel_dl,
                    &events,
                    hwnd_raw,
                    notify_msg,
                );
            }
        }

        let (lock, _) = &*control;
        if let Ok(mut g) = lock.lock() {
            g.busy = false;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_check(
    manual: bool,
    current_build: u64,
    override_url: Option<&str>,
    cancel: &AtomicBool,
    events: &Arc<Mutex<VecDeque<UpdateEvent>>>,
    hwnd_raw: isize,
    notify_msg: u32,
) {
    let (manifest_url, allow_local_http) = match override_url {
        Some(u) => (u, is_127_http(u)),
        None => (MANIFEST_URL, false),
    };

    if !is_allowed_update_url(manifest_url, allow_local_http) {
        if manual {
            push_event(
                events,
                hwnd_raw,
                notify_msg,
                UpdateEvent::CheckFailed("Could not check for updates.".into()),
            );
        }
        return;
    }

    let query_url = append_version_query(manifest_url, current_version(), current_build);
    let mut body = Vec::new();
    let res = net::get_stream(
        &query_url,
        &[("Accept", "application/json")],
        cancel,
        allow_local_http,
        true,
        MANIFEST_MAX_BYTES,
        MANIFEST_TIMEOUT,
        15_000,
        |chunk, _, _| {
            body.extend_from_slice(chunk);
            Ok(())
        },
    );

    let resp = match res {
        Ok(r) if r.status == 200 => r,
        Ok(_) | Err(_) => {
            if manual && !cancel.load(Ordering::Relaxed) {
                push_event(
                    events,
                    hwnd_raw,
                    notify_msg,
                    UpdateEvent::CheckFailed("Could not reach the update server.".into()),
                );
            }
            return;
        }
    };
    let _ = resp;

    let text = String::from_utf8_lossy(&body);
    let entry = match parse_manifest_entry(&text, MANIFEST_KEY, allow_local_http) {
        Ok(Some(e)) => e,
        Ok(None) => {
            if manual {
                push_event(events, hwnd_raw, notify_msg, UpdateEvent::UpToDate);
            }
            return;
        }
        Err(msg) => {
            if manual {
                push_event(events, hwnd_raw, notify_msg, UpdateEvent::CheckFailed(msg));
            }
            return;
        }
    };

    if !is_newer(&entry.version, entry.build, current_version(), current_build) {
        if manual {
            push_event(events, hwnd_raw, notify_msg, UpdateEvent::UpToDate);
        }
        return;
    }

    // Hash installed libmpv-2.dll ONLY when a newer offer exists, on this worker thread.
    let engine_hash = hash_installed_engine();
    let Some(offer) = choose_offer(&entry, engine_hash.as_deref()) else {
        if manual {
            let ev = if entry.unverified {
                UpdateEvent::CheckFailed("The update could not be verified".into())
            } else {
                UpdateEvent::UpToDate
            };
            push_event(events, hwnd_raw, notify_msg, ev);
        }
        return;
    };

    push_event(events, hwnd_raw, notify_msg, UpdateEvent::Offer(offer));
}

fn run_download(
    offer: &UpdateOffer,
    data_dir: &Path,
    allow_local_http: bool,
    cancel: &AtomicBool,
    events: &Arc<Mutex<VecDeque<UpdateEvent>>>,
    hwnd_raw: isize,
    notify_msg: u32,
) {
    if elevated() {
        let msg = "Restart without administrator rights to update".to_string();
        push_event(events, hwnd_raw, notify_msg, UpdateEvent::DownloadFailed(msg));
        return;
    }
    let Some(dir) = new_update_dir(&data_dir.join(UPDATE_DIR_NAME)) else {
        push_event(
            events,
            hwnd_raw,
            notify_msg,
            UpdateEvent::DownloadFailed("Could not prepare the update folder.".into()),
        );
        return;
    };

    let mut last_err = "Could not download the update.".to_string();

    for url in &offer.pkg.urls {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        if !is_allowed_update_url(url, allow_local_http) {
            continue;
        }

        let name = installer_file_name(url, offer.pkg.is_small);
        let final_path = dir.join(&name);
        let part_path = dir.join(format!("{name}.part"));
        let _ = fs::remove_file(&part_path);
        let _ = fs::remove_file(&final_path);

        match download_one_url(
            url,
            &part_path,
            &offer.pkg,
            allow_local_http,
            cancel,
            events,
            hwnd_raw,
            notify_msg,
        ) {
            Ok(()) => {
                if fs::rename(&part_path, &final_path).is_ok() {
                    match lock_checked(&final_path, &offer.pkg) {
                        Some(lock) => {
                            *held() = Some((final_path.clone(), lock));
                            push_event(
                                events,
                                hwnd_raw,
                                notify_msg,
                                UpdateEvent::Downloaded(final_path),
                            );
                            return;
                        }
                        None => last_err = "The update could not be verified".into(),
                    }
                } else {
                    last_err = "Could not save the downloaded update.".into();
                }
                let _ = fs::remove_file(&part_path);
                let _ = fs::remove_file(&final_path);
            }
            Err(DownloadErr::Cancelled) => {
                let _ = fs::remove_file(&part_path);
                return;
            }
            Err(DownloadErr::Failed(msg)) => {
                let _ = fs::remove_file(&part_path);
                last_err = msg;
            }
        }
    }

    if !cancel.load(Ordering::Relaxed) {
        push_event(events, hwnd_raw, notify_msg, UpdateEvent::DownloadFailed(last_err));
    }
}

enum DownloadErr {
    Cancelled,
    Failed(String),
}

#[allow(clippy::too_many_arguments)]
fn download_one_url(
    url: &str,
    part_path: &Path,
    pkg: &PackageSpec,
    allow_local_http: bool,
    cancel: &AtomicBool,
    events: &Arc<Mutex<VecDeque<UpdateEvent>>>,
    hwnd_raw: isize,
    notify_msg: u32,
) -> Result<(), DownloadErr> {
    let mut file = File::create(part_path)
        .map_err(|_| DownloadErr::Failed("Could not save the update file.".into()))?;
    let mut hasher = Sha256Hasher::new()
        .map_err(|_| DownloadErr::Failed("Could not verify the update file.".into()))?;

    let mut head = [0u8; 2];
    let mut head_len = 0usize;
    let mut last_pct: i32 = -1;

    let res = net::get_stream(
        url,
        &[],
        cancel,
        allow_local_http,
        true,
        PACKAGE_MAX_BYTES,
        PACKAGE_TIMEOUT,
        30_000,
        |chunk, done, header_total| {
            if head_len < 2 {
                let take = (2 - head_len).min(chunk.len());
                head[head_len..head_len + take].copy_from_slice(&chunk[..take]);
                head_len += take;
            }
            file.write_all(chunk).map_err(|_| NetError::Io)?;
            hasher.update(chunk).map_err(|_| NetError::Io)?;

            let total = if pkg.size > 0 { pkg.size } else { header_total };
            if total > 0 {
                let pct = ((done.saturating_mul(100)) / total).min(100) as i32;
                if pct > last_pct {
                    last_pct = pct;
                    push_event(
                        events,
                        hwnd_raw,
                        notify_msg,
                        UpdateEvent::Progress(pct as f32 / 100.0),
                    );
                }
            }
            Ok(())
        },
    );

    let resp = match res {
        Ok(r) => r,
        Err(NetError::Cancelled) => return Err(DownloadErr::Cancelled),
        Err(NetError::Timeout) => {
            return Err(DownloadErr::Failed("The update download timed out.".into()));
        }
        Err(_) => {
            return Err(DownloadErr::Failed("Could not download the update.".into()));
        }
    };

    if resp.status != 200 {
        return Err(DownloadErr::Failed("Could not download the update.".into()));
    }

    let _ = file.flush();
    drop(file);

    if pkg.size > 0 && resp.bytes_written != pkg.size {
        return Err(DownloadErr::Failed("The update download was incomplete.".into()));
    }
    if head_len < 2 || head != *b"MZ" {
        return Err(DownloadErr::Failed("The downloaded update is not valid.".into()));
    }

    let got_hash = hasher
        .finish_hex()
        .map_err(|_| DownloadErr::Failed("Could not verify the update file.".into()))?;
    if !got_hash.eq_ignore_ascii_case(&pkg.sha256) {
        return Err(DownloadErr::Failed("The update file failed verification.".into()));
    }

    if last_pct < 100 {
        push_event(events, hwnd_raw, notify_msg, UpdateEvent::Progress(1.0));
    }
    Ok(())
}

fn push_event(
    events: &Arc<Mutex<VecDeque<UpdateEvent>>>,
    hwnd_raw: isize,
    notify_msg: u32,
    ev: UpdateEvent,
) {
    {
        let mut guard = match events.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.push_back(ev);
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

// ---------------------------------------------------------------------------
// Pure manifest, version/build, and URL logic
// ---------------------------------------------------------------------------

fn test_override_url() -> Option<String> {
    if !cfg!(any(test, debug_assertions)) {
        return None;
    }
    env::var(UPDATE_URL_ENV)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Only `https://` is permitted, except `http://127.0.0.1` when `allow_local_http` is set by `RVP_UPDATE_URL`.
pub fn is_allowed_update_url(url: &str, allow_local_http: bool) -> bool {
    let trimmed = url.trim();
    if let Some(rest) = trimmed.strip_prefix("https://") {
        let host = rest.split(['/', '?']).next().unwrap_or("");
        return !host.is_empty() && !host.contains('@');
    }
    if allow_local_http && is_127_http(trimmed) {
        return true;
    }
    false
}

fn is_127_http(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split(['/', '?']).next().unwrap_or("");
    if authority.contains('@') {
        return false;
    }
    if authority == "127.0.0.1" {
        return true;
    }
    if let Some(port) = authority.strip_prefix("127.0.0.1:") {
        return !port.is_empty() && port.parse::<u16>().is_ok();
    }
    false
}

fn append_version_query(url: &str, ver: &str, build: u64) -> String {
    let sep = if url.contains('?') { '&' } else { '?' };
    format!("{url}{sep}v={ver}&b={build}")
}

fn parse_version(v: &str) -> Vec<u64> {
    v.trim()
        .trim_start_matches(['v', 'V'])
        .split(['-', '+'])
        .next()
        .unwrap_or("")
        .split('.')
        .map(|p| p.parse::<u64>().unwrap_or(0))
        .collect()
}

/// True when `(offer_ver, offer_build)` is strictly newer than `(current_ver, current_build)`.
pub fn is_newer(offer_ver: &str, offer_build: u64, current_ver: &str, current_build: u64) -> bool {
    let mut a = parse_version(offer_ver);
    let mut b = parse_version(current_ver);
    let n = a.len().max(b.len());
    a.resize(n, 0);
    b.resize(n, 0);
    match a.cmp(&b) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => offer_build > current_build,
    }
}

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn parse_package(val: &Value, is_small: bool, allow_local_http: bool) -> Option<PackageSpec> {
    let obj = val.as_object()?;
    let urls: Vec<String> = obj
        .get("urls")
        .and_then(Value::as_array)?
        .iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|u| is_allowed_update_url(u, allow_local_http))
        .map(str::to_string)
        .collect();
    if urls.is_empty() {
        return None;
    }
    let sha256 = obj.get("sha256").and_then(Value::as_str)?.trim().to_ascii_lowercase();
    if !is_valid_sha256_hex(&sha256) {
        return None;
    }
    let size = obj.get("size").and_then(Value::as_u64).filter(|&n| n > 0)?;
    Some(PackageSpec {
        urls,
        size,
        sha256,
        is_small,
    })
}

/// Parse the `"vp"` manifest entry. Missing `"vp"` returns `Ok(None)`; broken JSON returns `Err`.
pub fn parse_manifest_entry(
    manifest_json: &str,
    key: &str,
    allow_local_http: bool,
) -> Result<Option<ManifestEntry>, String> {
    parse_entry_with(manifest_json, key, allow_local_http, crate::sigcheck::verify)
}

/// `parse_manifest_entry` with the signature check given (tests of the rest have no signed entries).
fn parse_entry_with(
    manifest_json: &str,
    key: &str,
    allow_local_http: bool,
    verify: fn(&str, &str, u64, &str, &str) -> bool,
) -> Result<Option<ManifestEntry>, String> {
    let root: Value = serde_json::from_str(manifest_json)
        .map_err(|_| "The update information could not be read.".to_string())?;
    let Some(entry) = root.get(key) else {
        return Ok(None);
    };
    if entry.is_null() {
        return Ok(None);
    }
    let Some(version) = entry
        .get("version")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    let build = entry.get("build").and_then(Value::as_u64).unwrap_or(0);
    let notes = entry
        .get("notes")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();

    let signed_version = format!("{version}+{build}");
    let mut unverified = false;
    let mut signed = |name: &str, val: &Value, pkg: &PackageSpec| {
        let sig = val.get("sig").and_then(Value::as_str).unwrap_or("");
        let ok = verify(&format!("{key}.{name}"), &signed_version, pkg.size, &pkg.sha256, sig);
        unverified |= !ok;
        ok
    };

    let small = entry.get("small").and_then(|sv| {
        let pkg = parse_package(sv, true, allow_local_http).filter(|p| signed("small", sv, p))?;
        let engine = sv.get("engine").and_then(Value::as_str)?.trim().to_ascii_lowercase();
        is_valid_sha256_hex(&engine).then_some((pkg, engine))
    });
    let full = entry
        .get("full")
        .and_then(|fv| parse_package(fv, false, allow_local_http).filter(|p| signed("full", fv, p)));

    if small.is_none() && full.is_none() && !unverified {
        return Ok(None);
    }

    Ok(Some(ManifestEntry {
        version: version.to_string(),
        build,
        notes,
        small,
        full,
        unverified,
    }))
}

/// Pick `small` when the installed `libmpv-2.dll` SHA-256 equals `small.engine`, else `full`.
pub fn choose_offer(entry: &ManifestEntry, installed_engine_sha256: Option<&str>) -> Option<UpdateOffer> {
    let pkg = if let (Some((small_pkg, want_engine)), Some(got_engine)) =
        (&entry.small, installed_engine_sha256)
    {
        if got_engine.eq_ignore_ascii_case(want_engine) {
            small_pkg.clone()
        } else {
            entry.full.clone()?
        }
    } else {
        entry.full.clone()?
    };

    Some(UpdateOffer {
        version: entry.version.clone(),
        build: entry.build,
        notes: entry.notes.clone(),
        pkg,
    })
}

/// Convenience helper for pure tests: parse manifest, check newer, and choose package.
#[cfg(test)]
pub fn offer_from(
    manifest_json: &str,
    current_ver: &str,
    current_build: u64,
    installed_engine_sha256: Option<&str>,
    allow_local_http: bool,
) -> Result<Option<UpdateOffer>, String> {
    let Some(entry) = parse_entry_with(manifest_json, MANIFEST_KEY, allow_local_http, |_, _, _, _, _| true)? else {
        return Ok(None);
    };
    if !is_newer(&entry.version, entry.build, current_ver, current_build) {
        return Ok(None);
    }
    Ok(choose_offer(&entry, installed_engine_sha256))
}

fn installer_file_name(url: &str, is_small: bool) -> String {
    let without_query = url.split(['?', '#']).next().unwrap_or(url);
    if let Some(name) = without_query.rsplit('/').next() {
        let valid = name.to_ascii_lowercase().ends_with(".exe")
            && !name.is_empty()
            && !name.contains(['\\', ':', '/', '*', '"', '<', '>', '|'])
            && !name.contains("..");
        if valid {
            return name.to_string();
        }
    }
    if is_small {
        "RustVideoPlayer-update.exe".to_string()
    } else {
        "RustVideoPlayer-setup.exe".to_string()
    }
}

// ---------------------------------------------------------------------------
// Windows BCrypt SHA-256
// ---------------------------------------------------------------------------

pub(crate) struct Sha256Hasher {
    alg: BCRYPT_ALG_HANDLE,
    hash: BCRYPT_HASH_HANDLE,
}

impl Sha256Hasher {
    pub(crate) fn new() -> Result<Self, ()> {
        let mut alg = BCRYPT_ALG_HANDLE::default();
        let st = unsafe {
            BCryptOpenAlgorithmProvider(
                &mut alg,
                BCRYPT_SHA256_ALGORITHM,
                PCWSTR::null(),
                BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0),
            )
        };
        if !st.is_ok() {
            return Err(());
        }
        let mut hash = BCRYPT_HASH_HANDLE::default();
        let st = unsafe { BCryptCreateHash(alg, &mut hash, None, None, 0) };
        if !st.is_ok() {
            unsafe {
                let _ = BCryptCloseAlgorithmProvider(alg, 0);
            }
            return Err(());
        }
        Ok(Self { alg, hash })
    }

    pub(crate) fn update(&mut self, data: &[u8]) -> Result<(), ()> {
        if data.is_empty() {
            return Ok(());
        }
        let st = unsafe { BCryptHashData(self.hash, data, 0) };
        if st.is_ok() { Ok(()) } else { Err(()) }
    }

    pub(crate) fn finish_hex(self) -> Result<String, ()> {
        let mut digest = [0u8; 32];
        let st = unsafe { BCryptFinishHash(self.hash, &mut digest, 0) };
        if !st.is_ok() {
            return Err(());
        }
        Ok(to_hex_lower(&digest))
    }
}

impl Drop for Sha256Hasher {
    fn drop(&mut self) {
        unsafe {
            let _ = BCryptDestroyHash(self.hash);
            let _ = BCryptCloseAlgorithmProvider(self.alg, 0);
        }
    }
}

fn to_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

pub fn sha256_file(path: &Path) -> Option<String> {
    let mut f = File::open(path).ok()?;
    let mut hasher = Sha256Hasher::new().ok()?;
    let mut buf = vec![0u8; 128 * 1024];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]).ok()?;
    }
    hasher.finish_hex().ok()
}

fn hash_installed_engine() -> Option<String> {
    let exe = env::current_exe().ok()?;
    let dir = exe.parent()?;
    for name in ["libmpv-2.dll", "mpv-2.dll"] {
        let p = dir.join(name);
        if p.is_file() {
            return sha256_file(&p);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use super::*;

    const H_ENGINE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const H_OTHER: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const H_SMALL: &str = "1111111111111111111111111111111111111111111111111111111111111111";
    const H_FULL: &str = "2222222222222222222222222222222222222222222222222222222222222222";

    fn sample_manifest() -> String {
        json!({
            "other": { "version": "9.9.9" },
            "vp": {
                "version": "1.0.0",
                "build": 2026121202u64,
                "notes": ["Smaller updates", "Full screen maximize"],
                "small": {
                    "urls": [
                        "https://sajjad-majdi.ource--ode.workers.dev/dl/RustVideoPlayer-1.0.0-update.exe",
                        "https://github.com/Sajjad-Majdi/rvp/releases/download/v1.0.0/RustVideoPlayer-1.0.0-update.exe"
                    ],
                    "size": 620000,
                    "sha256": H_SMALL,
                    "engine": H_ENGINE
                },
                "full": {
                    "urls": [
                        "https://github.com/Sajjad-Majdi/rvp/releases/download/v1.0.0/RustVideoPlayer-1.0.0-setup.exe"
                    ],
                    "size": 34800000,
                    "sha256": H_FULL
                }
            }
        })
        .to_string()
    }

    #[test]
    fn unsigned_packages_are_not_offered() {
        let e = parse_manifest_entry(&sample_manifest(), MANIFEST_KEY, false)
            .unwrap()
            .unwrap();
        assert!(e.small.is_none() && e.full.is_none() && e.unverified);
        assert_eq!(choose_offer(&e, Some(H_ENGINE)), None);
    }

    /// The held file cannot be changed or removed, and it still starts.
    #[test]
    fn a_held_setup_starts_and_cannot_be_swapped() {
        let base = env::temp_dir().join(format!("rvp_update_test_{}", std::process::id()));
        let dir = new_update_dir(&base).unwrap();
        let path = dir.join("held-setup.exe");
        fs::copy(env::current_exe().unwrap(), &path).unwrap();
        let mut pkg = PackageSpec {
            urls: vec![],
            size: fs::metadata(&path).unwrap().len(),
            sha256: "0".repeat(64),
            is_small: true,
        };
        assert!(lock_checked(&path, &pkg).is_none());
        pkg.sha256 = sha256_file(&path).unwrap();
        let lock = lock_checked(&path, &pkg).unwrap();
        assert!(fs::OpenOptions::new().write(true).open(&path).is_err());
        assert!(fs::remove_file(&path).is_err());
        assert!(fs::rename(&dir, base.join("moved")).is_err());
        let run = ProcessCommand::new(&path)
            .arg("--list")
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(run.success());
        drop(lock);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn compares_version_then_build() {
        assert!(is_newer("1.0.1", 1, "1.0.0", 9999999999));
        assert!(is_newer("1.1.0", 0, "1.0.9", 0));
        assert!(is_newer("1.0.0", 2026121202, "1.0.0", 2026121201));
        assert!(!is_newer("1.0.0", 2026121201, "1.0.0", 2026121201));
        assert!(!is_newer("1.0.0", 2026121200, "1.0.0", 2026121201));
        assert!(!is_newer("0.9.9", 9999999999, "1.0.0", 1));
    }

    #[test]
    fn chooses_small_or_full_by_engine_hash() {
        let m = sample_manifest();
        // Matching engine -> small
        let o = offer_from(&m, "1.0.0", 2026121201, Some(H_ENGINE), false)
            .unwrap()
            .unwrap();
        assert!(o.pkg.is_small);
        assert_eq!(o.pkg.size, 620000);
        assert_eq!(o.pkg.urls.len(), 2);
        assert_eq!(o.notes.len(), 2);

        // Changed engine -> full
        let o_full = offer_from(&m, "1.0.0", 2026121201, Some(H_OTHER), false)
            .unwrap()
            .unwrap();
        assert!(!o_full.pkg.is_small);
        assert_eq!(o_full.pkg.size, 34800000);
        assert_eq!(o_full.pkg.sha256, H_FULL);

        // Missing engine -> full
        let o_missing = offer_from(&m, "1.0.0", 2026121201, None, false)
            .unwrap()
            .unwrap();
        assert!(!o_missing.pkg.is_small);

        // Same version and build -> UpToDate (None)
        assert_eq!(
            offer_from(&m, "1.0.0", 2026121202, Some(H_ENGINE), false).unwrap(),
            None
        );

        // Higher version always wins even with smaller build
        assert!(offer_from(&m, "0.9.9", 9999999999, Some(H_ENGINE), false)
            .unwrap()
            .is_some());
    }

    #[test]
    fn refuses_http_urls_and_handles_missing_key_or_broken_json() {
        let http_manifest = json!({
            "vp": {
                "version": "2.0.0",
                "build": 1,
                "small": {
                    "urls": ["http://example.com/a-update.exe"],
                    "size": 100,
                    "sha256": H_SMALL,
                    "engine": H_ENGINE
                },
                "full": {
                    "urls": ["http://127.0.0.1:8080/a-setup.exe"],
                    "size": 200,
                    "sha256": H_FULL
                }
            }
        })
        .to_string();

        // Normal mode: all http refused -> None
        assert_eq!(
            offer_from(&http_manifest, "1.0.0", 1, Some(H_ENGINE), false).unwrap(),
            None
        );
        // Test mode (allow_local_http=true): http://example.com still refused, http://127.0.0.1 accepted
        let local = offer_from(&http_manifest, "1.0.0", 1, Some(H_ENGINE), true)
            .unwrap()
            .unwrap();
        assert!(!local.pkg.is_small);
        assert_eq!(local.pkg.urls, vec!["http://127.0.0.1:8080/a-setup.exe"]);

        // Missing "vp" key -> Ok(None) (UpToDate)
        assert_eq!(
            offer_from(r#"{"es":{"version":"0.2.10"}}"#, "1.0.0", 1, None, false).unwrap(),
            None
        );

        // Broken JSON -> Err
        assert!(offer_from("{not json", "1.0.0", 1, None, false).is_err());
    }

    #[test]
    fn bcrypt_sha256_matches_standard_vector() {
        let mut h = Sha256Hasher::new().unwrap();
        h.update(b"abc").unwrap();
        assert_eq!(
            h.finish_hex().unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
