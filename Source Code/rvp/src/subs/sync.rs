//! Auto-sync an external subtitle to the video's audio track using a second headless libmpv handle.

use std::ffi::{c_char, c_int, c_void, CString, OsStr};
use std::fs::{self, File};
use std::io::Read;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, ERROR_PIPE_CONNECTED, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE, OPEN_EXISTING,
    PIPE_ACCESS_INBOUND,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
};

use crate::core::align::{align, AlignResult, Vad};
use crate::core::paths::{normalize_path_key, write_atomic};
use crate::core::subfile::parse_sub;
use crate::engine::ffi::*;

const PCM_RATE: u32 = 8000;
const MIN_CONFIDENCE: f32 = 0.35;
const IN_TIME_S: f64 = 0.3;
const PROP_SYNC_TIME_POS: u64 = 1;
const PROP_SYNC_DURATION: u64 = 2;

static PIPE_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub struct SyncDone {
    pub summary: String,
    #[allow(dead_code)]
    pub shift: f64,
    #[allow(dead_code)]
    pub fps_ratio: f64,
    #[allow(dead_code)]
    pub splits: usize,
    #[allow(dead_code)]
    pub confidence: f32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncError {
    Cancelled,
    Failed(String),
}

pub fn backup_path_for(sub_path: &Path, data_dir: &Path) -> PathBuf {
    let key = normalize_path_key(sub_path);
    let hash = fnv1a_64(key.as_bytes());
    data_dir.join("subs").join("backup").join(format!("{hash:016x}.bak"))
}

fn synced_marker_for(sub_path: &Path, data_dir: &Path) -> PathBuf {
    let key = normalize_path_key(sub_path);
    let hash = fnv1a_64(key.as_bytes());
    data_dir.join("subs").join("backup").join(format!("{hash:016x}.sig"))
}

/// True only if the subtitle currently on disk is still the exact synced output we wrote.
/// If the user replaced or edited the file externally, a stale backup must never overwrite it.
fn backup_matches_current(sub_path: &Path, current_bytes: &[u8], data_dir: &Path) -> bool {
    let bak = backup_path_for(sub_path, data_dir);
    if !bak.is_file() {
        return false;
    }
    let marker = synced_marker_for(sub_path, data_dir);
    let Ok(sig) = fs::read_to_string(&marker) else {
        return false;
    };
    sig.trim() == format!("{:016x}", fnv1a_64(current_bytes))
}

pub fn has_backup(sub_path: &Path, data_dir: &Path) -> bool {
    let Ok(cur) = fs::read(sub_path) else {
        return false;
    };
    backup_matches_current(sub_path, &cur, data_dir)
}

/// Restore the original subtitle bytes from backup and remove the backup file.
pub fn restore_backup(sub_path: &Path, data_dir: &Path) -> Result<(), String> {
    let bak = backup_path_for(sub_path, data_dir);
    let marker = synced_marker_for(sub_path, data_dir);
    if !bak.is_file() {
        return Err("No backup is available for this subtitle.".to_string());
    }
    let current = fs::read(sub_path)
        .map_err(|_| "Could not read the current subtitle file.".to_string())?;
    if !backup_matches_current(sub_path, &current, data_dir) {
        let _ = fs::remove_file(&bak);
        let _ = fs::remove_file(&marker);
        return Err(
            "This subtitle was changed after syncing, so the old backup can no longer be restored."
                .to_string(),
        );
    }
    let bytes = fs::read(&bak)
        .map_err(|_| "No backup is available for this subtitle.".to_string())?;
    write_atomic(sub_path, &bytes)
        .map_err(|_| "Could not restore the subtitle file.".to_string())?;
    let _ = fs::remove_file(&bak);
    let _ = fs::remove_file(&marker);
    Ok(())
}

/// Format a short plain-English summary for the completed alignment.
pub fn format_summary(res: &AlignResult) -> String {
    let has_shift = res.shift.abs() >= 0.15;
    let has_fps = (res.fps_ratio - 1.0).abs() >= 1e-4;
    let has_cuts = res.splits > 0;

    if !has_shift && !has_fps && !has_cuts {
        return "Already in time".to_string();
    }

    let mut parts: Vec<String> = Vec::with_capacity(3);
    if has_shift {
        if res.shift > 0.0 {
            parts.push(format!("Moved {:.1} s later", res.shift));
        } else {
            parts.push(format!("Moved {:.1} s earlier", res.shift.abs()));
        }
    }
    if has_fps {
        if parts.is_empty() {
            parts.push("Adjusted frame rate".to_string());
        } else {
            parts.push("adjusted frame rate".to_string());
        }
    }
    if has_cuts {
        let noun = if res.splits == 1 { "cut" } else { "cuts" };
        if parts.is_empty() {
            parts.push(format!("Fixed {} {}", res.splits, noun));
        } else {
            parts.push(format!("fixed {} {}", res.splits, noun));
        }
    }
    parts.join(", ")
}

/// Run the full auto-sync pipeline on a worker thread.
pub fn run_auto_sync(
    video_path: &Path,
    sub_path: &Path,
    audio_track_id: Option<i64>,
    known_duration: f64,
    data_dir: &Path,
    cancel: &AtomicBool,
    on_progress: &dyn Fn(f32, bool),
) -> Result<SyncDone, SyncError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(SyncError::Cancelled);
    }

    // Start from the original backup only when re-syncing our own previous output;
    // if the user replaced the subtitle on disk with a new file, treat the new file as the original.
    let bak_path = backup_path_for(sub_path, data_dir);
    let disk_bytes =
        fs::read(sub_path).map_err(|_| SyncError::Failed("Could not read the subtitle file.".into()))?;
    let reusing_backup = backup_matches_current(sub_path, &disk_bytes, data_dir);
    let source_bytes = if reusing_backup {
        fs::read(&bak_path).unwrap_or(disk_bytes)
    } else {
        disk_bytes
    };

    let sub_file = parse_sub(&source_bytes).map_err(SyncError::Failed)?;

    on_progress(0.0, false);

    // Extract speech energy using a second headless libmpv instance.
    let speech = extract_speech_vad(
        video_path,
        audio_track_id,
        known_duration,
        data_dir,
        cancel,
        &|frac| on_progress(frac, false),
    )?;

    if cancel.load(Ordering::Relaxed) {
        return Err(SyncError::Cancelled);
    }

    on_progress(0.0, true);
    let aligned = align(
        sub_file.cues(),
        &speech,
        &|frac| on_progress(frac, true),
        cancel,
    );

    if cancel.load(Ordering::Relaxed) {
        return Err(SyncError::Cancelled);
    }

    let Some(res) = aligned else {
        return Err(SyncError::Failed(
            "Could not match this subtitle to the audio.".to_string(),
        ));
    };

    if res.confidence < MIN_CONFIDENCE {
        return Err(SyncError::Failed(
            "Could not match this subtitle to the audio.".to_string(),
        ));
    }

    // A few tenths are the habit of whoever timed it (and of this measurement), not a mistake: leave the file alone.
    if res.splits == 0 && res.fps_ratio == 1.0 && res.shift.abs() < IN_TIME_S && !reusing_backup {
        return Ok(SyncDone { summary: "Already in time".into(), shift: 0.0, fps_ratio: 1.0, splits: 0, confidence: res.confidence });
    }

    // Back up the original bytes (or refresh backup if the user put a new file at the same path).
    if !reusing_backup {
        write_atomic(&bak_path, &source_bytes)
            .map_err(|_| SyncError::Failed("Could not back up the subtitle file.".into()))?;
    }

    let rewritten = sub_file.rewrite(&res.times);
    if cancel.load(Ordering::Acquire) {
        return Err(SyncError::Cancelled);
    }
    write_atomic(sub_path, &rewritten)
        .map_err(|_| SyncError::Failed("Could not write the synced subtitle file.".into()))?;
    let sig = format!("{:016x}", fnv1a_64(&rewritten));
    let _ = write_atomic(&synced_marker_for(sub_path, data_dir), sig.as_bytes());

    let summary = format_summary(&res);
    Ok(SyncDone {
        summary,
        shift: res.shift,
        fps_ratio: res.fps_ratio,
        splits: res.splits,
        confidence: res.confidence,
    })
}

fn extract_speech_vad(
    video_path: &Path,
    audio_track_id: Option<i64>,
    known_duration: f64,
    data_dir: &Path,
    cancel: &AtomicBool,
    on_progress: &dyn Fn(f32),
) -> Result<Vec<f32>, SyncError> {
    let api = MpvApi::load_default()
        .map_err(|_| SyncError::Failed("Could not start audio reader.".into()))?;

    match extract_via_named_pipe(&api, video_path, audio_track_id, known_duration, cancel, on_progress) {
        Ok(speech) => Ok(speech),
        Err(PipeExtractErr::Cancelled) => Err(SyncError::Cancelled),
        Err(PipeExtractErr::UseFallback) => {
            extract_via_temp_file(&api, video_path, audio_track_id, known_duration, data_dir, cancel, on_progress)
        }
        Err(PipeExtractErr::Failed(msg)) => Err(SyncError::Failed(msg)),
    }
}

enum PipeExtractErr {
    Cancelled,
    UseFallback,
    Failed(String),
}

fn extract_via_named_pipe(
    api: &MpvApi,
    video_path: &Path,
    audio_track_id: Option<i64>,
    known_duration: f64,
    cancel: &AtomicBool,
    on_progress: &dyn Fn(f32),
) -> Result<Vec<f32>, PipeExtractErr> {
    let seq = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
    let pipe_name = format!(r"\\.\pipe\rvp-pcm-{}-{}", std::process::id(), seq);
    let wide = to_wide_null(&pipe_name);

    let handle = unsafe {
        CreateNamedPipeW(
            PCWSTR(wide.as_ptr()),
            PIPE_ACCESS_INBOUND,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            1,
            0,
            131_072,
            0,
            None,
        )
    };
    let pipe_handle = if handle.is_invalid() {
        return Err(PipeExtractErr::UseFallback);
    } else {
        handle
    };

    let connected = Arc::new(AtomicBool::new(false));
    let samples_read = Arc::new(AtomicU64::new(0));
    let conn_bg = Arc::clone(&connected);
    let samples_bg = Arc::clone(&samples_read);
    let handle_raw = pipe_handle.0 as isize;

    let reader = thread::Builder::new()
        .name("rvp-pcm-pipe".into())
        .spawn(move || {
            let h = HANDLE(handle_raw as *mut c_void);
            let ok = match unsafe { ConnectNamedPipe(h, None) } {
                Ok(()) => true,
                Err(e) => e.code() == ERROR_PIPE_CONNECTED.to_hresult(),
            };
            conn_bg.store(true, Ordering::Release);

            let mut vad = Vad::new(PCM_RATE);
            if ok {
                let mut raw_buf = [0u8; 32 * 1024];
                let mut pcm_buf = Vec::with_capacity(16 * 1024 + 1);
                let mut carry: Option<u8> = None;
                loop {
                    let mut n: u32 = 0;
                    let res = unsafe { ReadFile(h, Some(&mut raw_buf), Some(&mut n), None) };
                    if res.is_err() || n == 0 {
                        break;
                    }
                    decode_s16le_into(&raw_buf[..n as usize], &mut carry, &mut pcm_buf);
                    if !pcm_buf.is_empty() {
                        vad.push(&pcm_buf);
                        samples_bg.fetch_add(pcm_buf.len() as u64, Ordering::Relaxed);
                        pcm_buf.clear();
                    }
                }
            }
            unsafe {
                let _ = DisconnectNamedPipe(h);
                let _ = CloseHandle(h);
            }
            vad
        })
        .map_err(|_| {
            unsafe {
                let _ = CloseHandle(pipe_handle);
            }
            PipeExtractErr::UseFallback
        })?;

    let mpv_res = run_headless_mpv(
        api,
        video_path,
        audio_track_id,
        &pipe_name,
        PCM_RATE,
        None,
        known_duration,
        &samples_read,
        cancel,
        Some(on_progress),
    );

    // Snapshot whether mpv actually connected BEFORE our dummy unblock flips `connected` to true.
    let mpv_connected = connected.load(Ordering::Acquire);
    if !mpv_connected {
        let _ = unblock_named_pipe(&wide);
    }

    let vad = reader
        .join()
        .map_err(|_| PipeExtractErr::Failed("Could not read the video audio.".into()))?;

    match mpv_res {
        Ok(()) => {
            if cancel.load(Ordering::Relaxed) {
                return Err(PipeExtractErr::Cancelled);
            }
            if vad.bins() < 50 {
                // If mpv never connected to the pipe, try temp file fallback once before failing.
                if !mpv_connected {
                    return Err(PipeExtractErr::UseFallback);
                }
                return Err(PipeExtractErr::Failed(
                    "Could not read the video audio.".into(),
                ));
            }
            Ok(vad.finish())
        }
        Err(MpvRunErr::Cancelled) => Err(PipeExtractErr::Cancelled),
        Err(MpvRunErr::AoFailed) => Err(PipeExtractErr::UseFallback),
        Err(MpvRunErr::Other(msg)) => Err(PipeExtractErr::Failed(msg)),
    }
}

struct RemoveOnDrop(PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn extract_via_temp_file(
    api: &MpvApi,
    video_path: &Path,
    audio_track_id: Option<i64>,
    known_duration: f64,
    data_dir: &Path,
    cancel: &AtomicBool,
    on_progress: &dyn Fn(f32),
) -> Result<Vec<f32>, SyncError> {
    let tmp_dir = data_dir.join("subs");
    let _ = fs::create_dir_all(&tmp_dir);
    let seq = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = tmp_dir.join(format!("pcm-{}-{}.raw", std::process::id(), seq));
    let _cleanup = RemoveOnDrop(tmp_path.clone());

    let mpv_done = Arc::new(AtomicBool::new(false));
    let samples_read = Arc::new(AtomicU64::new(0));
    let done_bg = Arc::clone(&mpv_done);
    let samples_bg = Arc::clone(&samples_read);
    let read_path = tmp_path.clone();

    let reader = thread::Builder::new()
        .name("rvp-pcm-file".into())
        .spawn(move || {
            let mut vad = Vad::new(PCM_RATE);
            let mut file: Option<File> = None;
            let mut raw_buf = [0u8; 32 * 1024];
            let mut pcm_buf = Vec::with_capacity(16 * 1024 + 1);
            let mut carry: Option<u8> = None;

            loop {
                if file.is_none() {
                    match File::open(&read_path) {
                        Ok(f) => file = Some(f),
                        Err(_) => {
                            if done_bg.load(Ordering::Acquire) {
                                break;
                            }
                            thread::sleep(Duration::from_millis(10));
                            continue;
                        }
                    }
                }
                if let Some(ref mut f) = file {
                    match f.read(&mut raw_buf) {
                        Ok(0) => {
                            if done_bg.load(Ordering::Acquire) {
                                break;
                            }
                            thread::sleep(Duration::from_millis(10));
                        }
                        Ok(n) => {
                            decode_s16le_into(&raw_buf[..n], &mut carry, &mut pcm_buf);
                            if !pcm_buf.is_empty() {
                                vad.push(&pcm_buf);
                                samples_bg.fetch_add(pcm_buf.len() as u64, Ordering::Relaxed);
                                pcm_buf.clear();
                            }
                        }
                        Err(_) => break,
                    }
                }
            }
            vad
        })
        .map_err(|_| SyncError::Failed("Could not read the video audio.".into()))?;

    let tmp_str = tmp_path.to_string_lossy().into_owned();
    let mpv_res = run_headless_mpv(
        api,
        video_path,
        audio_track_id,
        &tmp_str,
        PCM_RATE,
        None,
        known_duration,
        &samples_read,
        cancel,
        Some(on_progress),
    );
    mpv_done.store(true, Ordering::Release);

    let vad = reader
        .join()
        .map_err(|_| SyncError::Failed("Could not read the video audio.".into()))?;

    match mpv_res {
        Ok(()) => {
            if cancel.load(Ordering::Relaxed) {
                return Err(SyncError::Cancelled);
            }
            if vad.bins() < 50 {
                return Err(SyncError::Failed("Could not read the video audio.".into()));
            }
            Ok(vad.finish())
        }
        Err(MpvRunErr::Cancelled) => Err(SyncError::Cancelled),
        Err(MpvRunErr::AoFailed) | Err(MpvRunErr::Other(_)) => {
            Err(SyncError::Failed("Could not read the video audio.".into()))
        }
    }
}

enum MpvRunErr {
    Cancelled,
    AoFailed,
    Other(String),
}

struct HeadlessMpv<'a> {
    api: &'a MpvApi,
    handle: *mut mpv_handle,
}

impl Drop for HeadlessMpv<'_> {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                (self.api.mpv_terminate_destroy)(self.handle);
            }
            self.handle = ptr::null_mut();
        }
    }
}

/// Stream mono s16le PCM from `media_path` via a headless libmpv (`ao=pcm`) over a named pipe.
/// Used by the music spectrum worker so audio decoding shares the exact pipe machinery as subtitle sync.
pub fn stream_pcm_over_pipe<F>(
    api: &MpvApi,
    media_path: &Path,
    sample_rate: u32,
    start_secs: Option<f64>,
    low_priority: bool,
    cancel: &AtomicBool,
    mut on_samples: F,
) -> Result<(), ()>
where
    F: FnMut(&[i16]) -> bool + Send + 'static,
{
    if cancel.load(Ordering::Acquire) {
        return Ok(());
    }

    let seq = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
    let pipe_name = format!(r"\\.\pipe\rvp-pcm-{}-{}", std::process::id(), seq);
    let wide = to_wide_null(&pipe_name);

    let handle = unsafe {
        CreateNamedPipeW(
            PCWSTR(wide.as_ptr()),
            PIPE_ACCESS_INBOUND,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            1,
            0,
            131_072,
            0,
            None,
        )
    };
    if handle.is_invalid() {
        return Err(());
    }

    let connected = Arc::new(AtomicBool::new(false));
    let reader_stop = Arc::new(AtomicBool::new(false));
    let samples_read = Arc::new(AtomicU64::new(0));
    let conn_bg = Arc::clone(&connected);
    let stop_bg = Arc::clone(&reader_stop);
    let handle_raw = handle.0 as isize;

    let reader = thread::Builder::new()
        .name("rvp-spec-pipe".into())
        .spawn(move || {
            if low_priority {
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
            }
            let h = HANDLE(handle_raw as *mut c_void);
            let ok = match unsafe { ConnectNamedPipe(h, None) } {
                Ok(()) => true,
                Err(e) => e.code() == ERROR_PIPE_CONNECTED.to_hresult(),
            };
            conn_bg.store(true, Ordering::Release);

            if ok {
                let mut raw_buf = [0u8; 32 * 1024];
                let mut pcm_buf = Vec::with_capacity(16 * 1024 + 1);
                let mut carry: Option<u8> = None;
                loop {
                    if stop_bg.load(Ordering::Acquire) {
                        break;
                    }
                    let mut n: u32 = 0;
                    let res = unsafe { ReadFile(h, Some(&mut raw_buf), Some(&mut n), None) };
                    if res.is_err() || n == 0 {
                        break;
                    }
                    decode_s16le_into(&raw_buf[..n as usize], &mut carry, &mut pcm_buf);
                    if !pcm_buf.is_empty() {
                        let keep_going = on_samples(&pcm_buf);
                        pcm_buf.clear();
                        if !keep_going {
                            stop_bg.store(true, Ordering::Release);
                            break;
                        }
                    }
                }
            }
            unsafe {
                let _ = DisconnectNamedPipe(h);
                let _ = CloseHandle(h);
            }
        })
        .map_err(|_| {
            unsafe {
                let _ = CloseHandle(handle);
            }
        })?;

    // Combine external cancellation and reader early-stop (e.g. 2h cap) so mpv stops promptly.
    let combined_cancel = CombinedCancel {
        outer: cancel,
        inner: &reader_stop,
    };
    let mpv_res = run_headless_mpv_inner(
        api,
        media_path,
        None,
        &pipe_name,
        sample_rate,
        start_secs,
        0.0,
        &samples_read,
        &combined_cancel,
        None,
    );

    // After a normal end the last seconds still wait in the pipe: the reader goes on until it is empty.
    if mpv_res.is_err() || !connected.load(Ordering::Acquire) {
        reader_stop.store(true, Ordering::Release);
    }
    if !connected.load(Ordering::Acquire) {
        unblock_named_pipe(&wide);
    }
    let _ = reader.join();

    match mpv_res {
        Ok(()) | Err(MpvRunErr::Cancelled) => Ok(()),
        Err(MpvRunErr::AoFailed) | Err(MpvRunErr::Other(_)) => Err(()),
    }
}

struct CombinedCancel<'a> {
    outer: &'a AtomicBool,
    inner: &'a AtomicBool,
}

impl CombinedCancel<'_> {
    fn is_cancelled(&self) -> bool {
        self.outer.load(Ordering::Acquire) || self.inner.load(Ordering::Acquire)
    }
}

fn run_headless_mpv(
    api: &MpvApi,
    video_path: &Path,
    audio_track_id: Option<i64>,
    pcm_target: &str,
    sample_rate: u32,
    start_secs: Option<f64>,
    known_duration: f64,
    samples_read: &AtomicU64,
    cancel: &AtomicBool,
    on_progress: Option<&dyn Fn(f32)>,
) -> Result<(), MpvRunErr> {
    let never = AtomicBool::new(false);
    let combined = CombinedCancel {
        outer: cancel,
        inner: &never,
    };
    run_headless_mpv_inner(
        api,
        video_path,
        audio_track_id,
        pcm_target,
        sample_rate,
        start_secs,
        known_duration,
        samples_read,
        &combined,
        on_progress,
    )
}

fn run_headless_mpv_inner(
    api: &MpvApi,
    video_path: &Path,
    audio_track_id: Option<i64>,
    pcm_target: &str,
    sample_rate: u32,
    start_secs: Option<f64>,
    known_duration: f64,
    samples_read: &AtomicU64,
    cancel: &CombinedCancel<'_>,
    on_progress: Option<&dyn Fn(f32)>,
) -> Result<(), MpvRunErr> {
    let handle = unsafe { (api.mpv_create)() };
    if handle.is_null() {
        return Err(MpvRunErr::Other("Could not start audio reader.".into()));
    }
    let mpv = HeadlessMpv { api, handle };

    let aid_str = audio_track_id
        .map(|id| id.to_string())
        .unwrap_or_else(|| "auto".to_string());
    let rate_str = sample_rate.to_string();

    let options: &[(&str, &str)] = &[
        ("vid", "no"),
        ("sid", "no"),
        ("aid", &aid_str),
        ("audio-display", "no"),
        ("cover-art-auto", "no"),
        ("ao", "pcm"),
        ("ao-pcm-waveheader", "no"),
        ("ao-pcm-file", pcm_target),
        ("audio-samplerate", &rate_str),
        ("audio-channels", "mono"),
        ("audio-format", "s16"),
        ("idle", "yes"),
        ("terminal", "no"),
        ("config", "no"),
        ("load-scripts", "no"),
        ("ytdl", "no"),
        ("access-references", "no"),
        ("osc", "no"),
        ("volume", "100"),
        ("replaygain", "no"),
        ("force-window", "no"),
    ];

    for &(k, v) in options {
        let _ = set_opt(api, mpv.handle, k, v);
    }
    if let Some(s) = start_secs.filter(|s| s.is_finite() && *s > 0.0) {
        let _ = set_opt(api, mpv.handle, "hr-seek", "yes");
        let _ = set_opt(api, mpv.handle, "start", &format!("{s:.3}"));
    }

    if unsafe { (api.mpv_initialize)(mpv.handle) } < 0 {
        return Err(MpvRunErr::AoFailed);
    }

    if on_progress.is_some() {
        observe_prop(api, mpv.handle, PROP_SYNC_TIME_POS, "time-pos", MPV_FORMAT_DOUBLE);
        observe_prop(api, mpv.handle, PROP_SYNC_DURATION, "duration", MPV_FORMAT_DOUBLE);
    }

    let video_str = video_path.to_string_lossy();
    if mpv_cmd(api, mpv.handle, &["loadfile", &video_str, "replace"]) < 0 {
        return Err(MpvRunErr::Other("Could not open this media file.".into()));
    }

    let mut duration = if known_duration.is_finite() && known_duration > 0.0 {
        known_duration
    } else {
        0.0
    };
    let mut last_pos = 0.0f64;
    let mut last_reported_frac = -1.0f32;
    let mut last_reported_at = Instant::now() - Duration::from_secs(1);

    loop {
        if cancel.is_cancelled() {
            let _ = mpv_cmd(api, mpv.handle, &["stop"]);
            return Err(MpvRunErr::Cancelled);
        }

        let ev_ptr = unsafe { (api.mpv_wait_event)(mpv.handle, 0.02) };
        if ev_ptr.is_null() {
            continue;
        }
        let ev = unsafe { &*ev_ptr };
        match ev.event_id {
            MPV_EVENT_SHUTDOWN => break,
            MPV_EVENT_END_FILE => {
                if !ev.data.is_null() {
                    let end = unsafe { &*(ev.data as *const mpv_event_end_file) };
                    if end.reason == MPV_END_FILE_REASON_ERROR {
                        if end.error == MPV_ERROR_AO_INIT_FAILED {
                            return Err(MpvRunErr::AoFailed);
                        }
                        return Err(MpvRunErr::Other("Could not read the video audio.".into()));
                    }
                }
                break;
            }
            MPV_EVENT_PROPERTY_CHANGE if !ev.data.is_null() => {
                let prop = unsafe { &*(ev.data as *const mpv_event_property) };
                if prop.format == MPV_FORMAT_DOUBLE && !prop.data.is_null() {
                    let v = unsafe { *(prop.data as *const f64) };
                    if v.is_finite() && v >= 0.0 {
                        match ev.reply_userdata {
                            PROP_SYNC_TIME_POS => last_pos = v,
                            PROP_SYNC_DURATION if v > 0.0 => duration = v,
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }

        if let Some(report) = on_progress {
            if duration > 0.0 {
                let pcm_secs = samples_read.load(Ordering::Relaxed) as f64 / sample_rate as f64;
                let pos = last_pos.max(pcm_secs);
                let frac = (pos / duration).clamp(0.0, 1.0) as f32;
                if (frac - last_reported_frac).abs() >= 0.02
                    || last_reported_at.elapsed() >= Duration::from_millis(80)
                {
                    report(frac);
                    last_reported_frac = frac;
                    last_reported_at = Instant::now();
                }
            }
        }
    }

    if let Some(report) = on_progress {
        report(1.0);
    }
    Ok(())
}

fn decode_s16le_into(bytes: &[u8], carry: &mut Option<u8>, out: &mut Vec<i16>) {
    let mut i = 0;
    if let Some(prev) = carry.take() {
        if let Some(&first) = bytes.first() {
            out.push(i16::from_le_bytes([prev, first]));
            i = 1;
        } else {
            *carry = Some(prev);
            return;
        }
    }
    let rest = &bytes[i..];
    let pairs = rest.len() / 2;
    for k in 0..pairs {
        out.push(i16::from_le_bytes([rest[2 * k], rest[2 * k + 1]]));
    }
    if rest.len() % 2 == 1 {
        *carry = Some(rest[rest.len() - 1]);
    }
}

fn unblock_named_pipe(wide_name: &[u16]) {
    if let Ok(h) = unsafe {
        CreateFileW(
            PCWSTR(wide_name.as_ptr()),
            GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    } {
        if !h.is_invalid() {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
    }
}

fn set_opt(api: &MpvApi, h: *mut mpv_handle, k: &str, v: &str) -> c_int {
    let Ok(ck) = CString::new(k) else {
        return MPV_ERROR_INVALID_PARAMETER;
    };
    let Ok(cv) = CString::new(v) else {
        return MPV_ERROR_INVALID_PARAMETER;
    };
    unsafe { (api.mpv_set_option_string)(h, ck.as_ptr(), cv.as_ptr()) }
}

fn observe_prop(api: &MpvApi, h: *mut mpv_handle, id: u64, name: &str, fmt: c_int) {
    if let Ok(c_name) = CString::new(name) {
        unsafe {
            (api.mpv_observe_property)(h, id, c_name.as_ptr(), fmt);
        }
    }
}

fn mpv_cmd(api: &MpvApi, h: *mut mpv_handle, args: &[&str]) -> c_int {
    let mut c_args = Vec::with_capacity(args.len());
    for &a in args {
        let Ok(cs) = CString::new(a) else {
            return MPV_ERROR_INVALID_PARAMETER;
        };
        c_args.push(cs);
    }
    let mut ptrs: Vec<*const c_char> = c_args.iter().map(|s| s.as_ptr()).collect();
    ptrs.push(ptr::null());
    unsafe { (api.mpv_command)(h, ptrs.as_ptr()) }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_clear_summaries() {
        let mk = |shift, fps_ratio, splits| AlignResult {
            times: vec![],
            fps_ratio,
            shift,
            splits,
            confidence: 0.9,
        };
        assert_eq!(format_summary(&mk(0.05, 1.0, 0)), "Already in time");
        assert_eq!(format_summary(&mk(2.4, 1.0, 0)), "Moved 2.4 s later");
        assert_eq!(
            format_summary(&mk(-0.8, 1.0, 2)),
            "Moved 0.8 s earlier, fixed 2 cuts"
        );
        assert_eq!(format_summary(&mk(0.0, 25.0 / 23.976, 0)), "Adjusted frame rate");
        assert_eq!(format_summary(&mk(0.0, 1.0, 1)), "Fixed 1 cut");
    }

    #[test]
    fn s16le_decoder_handles_odd_chunk_boundaries() {
        let mut carry = None;
        let mut out = Vec::new();
        let bytes = [0x34u8, 0x12, 0xFF, 0x7F, 0x00, 0x80];
        decode_s16le_into(&bytes[..3], &mut carry, &mut out);
        decode_s16le_into(&bytes[3..], &mut carry, &mut out);
        assert!(carry.is_none());
        assert_eq!(out, vec![0x1234, 0x7FFF, -32768]);
    }
}
