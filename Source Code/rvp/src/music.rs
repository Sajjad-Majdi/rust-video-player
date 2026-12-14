//! Background workers for music metadata, cover art (WIC + LRU cache) and FFT spectrum.
//! All disk I/O, COM/WIC decoding and headless libmpv audio reading run strictly off the UI thread.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rust_video_player::core::music::{CoverArt, Spectrum, TrackInfo, BANDS, SPECTRUM_FPS};
use rust_video_player::core::spectrum::{SpectrumAnalyzer, SPECTRUM_SAMPLE_RATE};
use rust_video_player::core::tags::{extract_cover_colors, read_audio_meta, read_track_info};
use windows::core::Interface;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmapSource, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
    WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::engine::ffi::MpvApi;
use crate::subs::sync::stream_pcm_over_pipe;

const MAX_COVER_SIDE: u32 = 720;
const MAX_COVER_FILE_BYTES: u64 = 24 * 1024 * 1024;
const MAX_DECODE_DIM: u32 = 16_384;
const MAX_DECODE_PIXELS: u64 = 64_000_000;
const COVER_LRU_CAP: usize = 8;
const TAG_BATCH_SIZE: usize = 48;
const TAG_BATCH_MAX_MS: u64 = 45;
/// Start headless spectrum decode near the resume point when resuming >= 30 s into a long audio file.
const RESUME_SPECTRUM_SEEK_MIN_SECS: f64 = 30.0;
const RESUME_SPECTRUM_LEAD_SECS: f64 = 2.0;

const FOLDER_COVER_NAMES: &[&str] = &["cover", "folder", "front", "album"];
const FOLDER_COVER_EXTS: &[&str] = &["jpg", "jpeg", "png", "webp"];

pub enum MusicEvent {
    TrackReady {
        serial: u64,
        track: TrackInfo,
    },
    CoverReady {
        serial: u64,
        cover: Option<Arc<CoverArt>>,
    },
    PlaylistTagsBatch {
        folder_serial: u64,
        items: Vec<(PathBuf, TrackInfo)>,
    },
}

struct MetaJob {
    serial: u64,
    path: PathBuf,
}

struct SpectrumJob {
    path: PathBuf,
    start_secs: Option<f64>,
    spectrum: Arc<Spectrum>,
    cancel: Arc<AtomicBool>,
}

struct PlaylistTagsJob {
    folder_serial: u64,
    paths: Vec<PathBuf>,
    cancel: Arc<AtomicBool>,
}

struct Slot<T> {
    mutex: Mutex<Option<T>>,
    cv: Condvar,
}

impl<T> Slot<T> {
    fn new() -> Self {
        Self {
            mutex: Mutex::new(None),
            cv: Condvar::new(),
        }
    }

    fn set(&self, job: T) {
        let mut g = match self.mutex.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        *g = Some(job);
        self.cv.notify_one();
    }

    fn take_wait(&self, shutdown: &AtomicBool) -> Option<T> {
        let mut g = match self.mutex.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        loop {
            if let Some(job) = g.take() {
                return Some(job);
            }
            if shutdown.load(Ordering::Acquire) {
                return None;
            }
            g = match self.cv.wait(g) {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
        }
    }

    fn clear(&self) {
        let mut g = match self.mutex.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        *g = None;
    }

    fn wake(&self) {
        self.cv.notify_all();
    }
}

/// Coordinates background song tags/cover (WIC + LRU), batched playlist tags, and FFT spectrum.
/// Workers start lazily on the first music file opened so video-only sessions have zero overhead.
pub struct MusicService {
    hwnd_raw: isize,
    notify_msg: u32,
    events: Arc<Mutex<VecDeque<MusicEvent>>>,
    shutdown: Arc<AtomicBool>,

    active_song_serial: Arc<AtomicU64>,
    meta_slot: Arc<Slot<MetaJob>>,
    meta_started: bool,

    spec_slot: Arc<Slot<SpectrumJob>>,
    spec_cancel: Arc<AtomicBool>,
    spec_started: bool,

    tags_slot: Arc<Slot<PlaylistTagsJob>>,
    tags_cancel: Arc<AtomicBool>,
    tags_started: bool,
}

impl MusicService {
    pub fn new(hwnd: HWND, notify_msg: u32) -> Self {
        Self {
            hwnd_raw: hwnd.0 as isize,
            notify_msg,
            events: Arc::new(Mutex::new(VecDeque::new())),
            shutdown: Arc::new(AtomicBool::new(false)),
            active_song_serial: Arc::new(AtomicU64::new(0)),
            meta_slot: Arc::new(Slot::new()),
            meta_started: false,
            spec_slot: Arc::new(Slot::new()),
            spec_cancel: Arc::new(AtomicBool::new(false)),
            spec_started: false,
            tags_slot: Arc::new(Slot::new()),
            tags_cancel: Arc::new(AtomicBool::new(false)),
            tags_started: false,
        }
    }

    /// Start background tag, cover, and spectrum work for a newly opened song.
    /// Returns the shared `Arc<Spectrum>` immediately so the host can place it in `MusicView` once.
    pub fn start_song(
        &mut self,
        serial: u64,
        path: PathBuf,
        resume_pos: Option<f64>,
    ) -> Arc<Spectrum> {
        self.active_song_serial.store(serial, Ordering::Release);
        self.ensure_meta_worker();
        self.meta_slot.set(MetaJob {
            serial,
            path: path.clone(),
        });

        // Cancel any previous spectrum decode immediately before starting the new song's spectrum.
        self.spec_cancel.store(true, Ordering::Release);
        let cancel = Arc::new(AtomicBool::new(false));
        self.spec_cancel = Arc::clone(&cancel);

        let (start_frame, start_secs) = match resume_pos {
            Some(pos) if pos.is_finite() && pos >= RESUME_SPECTRUM_SEEK_MIN_SECS => {
                let raw_start = (pos - RESUME_SPECTRUM_LEAD_SECS).max(0.0);
                let frame = (raw_start * SPECTRUM_FPS).floor() as usize;
                (frame, Some(frame as f64 / SPECTRUM_FPS))
            }
            _ => (0, None),
        };
        let spectrum = Arc::new(Spectrum::with_start_frame(start_frame));

        self.ensure_spectrum_worker();
        self.spec_slot.set(SpectrumJob {
            path,
            start_secs,
            spectrum: Arc::clone(&spectrum),
            cancel,
        });

        spectrum
    }

    /// Cancel active song cover/spectrum work (e.g. when closing music or switching to video).
    pub fn cancel_song(&mut self) {
        self.active_song_serial.store(0, Ordering::Release);
        self.meta_slot.clear();
        self.spec_cancel.store(true, Ordering::Release);
        self.spec_slot.clear();
    }

    /// Start a batched background tag scan for the active music folder playlist.
    pub fn start_playlist_tags(&mut self, folder_serial: u64, paths: Vec<PathBuf>) {
        self.tags_cancel.store(true, Ordering::Release);
        if paths.is_empty() {
            self.tags_slot.clear();
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.tags_cancel = Arc::clone(&cancel);
        self.ensure_tags_worker();
        self.tags_slot.set(PlaylistTagsJob {
            folder_serial,
            paths,
            cancel,
        });
    }

    pub fn cancel_playlist_tags(&mut self) {
        self.tags_cancel.store(true, Ordering::Release);
        self.tags_slot.clear();
    }

    pub fn drain_events(&self) -> Vec<MusicEvent> {
        let mut g = match self.events.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        g.drain(..).collect()
    }

    pub fn shutdown(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        self.cancel_song();
        self.cancel_playlist_tags();
        self.meta_slot.wake();
        self.spec_slot.wake();
        self.tags_slot.wake();
    }

    fn ensure_meta_worker(&mut self) {
        if self.meta_started {
            return;
        }
        self.meta_started = true;
        let slot = Arc::clone(&self.meta_slot);
        let shutdown = Arc::clone(&self.shutdown);
        let active_serial = Arc::clone(&self.active_song_serial);
        let events = Arc::clone(&self.events);
        let hwnd_raw = self.hwnd_raw;
        let notify_msg = self.notify_msg;

        let _ = thread::Builder::new()
            .name("rvp-music-meta".into())
            .spawn(move || {
                let com_ok =
                    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
                let factory: Option<IWICImagingFactory> = if com_ok {
                    unsafe {
                        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()
                    }
                } else {
                    None
                };
                let mut lru = CoverLru::new(COVER_LRU_CAP);

                while let Some(job) = slot.take_wait(&shutdown) {
                    if active_serial.load(Ordering::Acquire) != job.serial {
                        continue;
                    }
                    let parsed = read_audio_meta(&job.path, true);
                    if active_serial.load(Ordering::Acquire) != job.serial {
                        continue;
                    }
                    push_event(
                        &events,
                        hwnd_raw,
                        notify_msg,
                        MusicEvent::TrackReady {
                            serial: job.serial,
                            track: parsed.track,
                        },
                    );

                    if active_serial.load(Ordering::Acquire) != job.serial {
                        continue;
                    }
                    let cover = decode_song_cover(
                        factory.as_ref(),
                        &mut lru,
                        &job.path,
                        parsed.cover.as_deref(),
                    );
                    if active_serial.load(Ordering::Acquire) != job.serial {
                        continue;
                    }
                    push_event(
                        &events,
                        hwnd_raw,
                        notify_msg,
                        MusicEvent::CoverReady {
                            serial: job.serial,
                            cover,
                        },
                    );
                }

                drop(factory);
                if com_ok {
                    unsafe {
                        CoUninitialize();
                    }
                }
            });
    }

    fn ensure_spectrum_worker(&mut self) {
        if self.spec_started {
            return;
        }
        self.spec_started = true;
        let slot = Arc::clone(&self.spec_slot);
        let shutdown = Arc::clone(&self.shutdown);

        let _ = thread::Builder::new()
            .name("rvp-spectrum".into())
            .spawn(move || {
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                let api = match MpvApi::load_default() {
                    Ok(a) => a,
                    Err(_) => return,
                };
                while let Some(job) = slot.take_wait(&shutdown) {
                    if shutdown.load(Ordering::Acquire) || job.cancel.load(Ordering::Acquire) {
                        continue;
                    }
                    run_spectrum_job(&api, &job);
                }
            });
    }

    fn ensure_tags_worker(&mut self) {
        if self.tags_started {
            return;
        }
        self.tags_started = true;
        let slot = Arc::clone(&self.tags_slot);
        let shutdown = Arc::clone(&self.shutdown);
        let events = Arc::clone(&self.events);
        let hwnd_raw = self.hwnd_raw;
        let notify_msg = self.notify_msg;

        let _ = thread::Builder::new()
            .name("rvp-music-tags".into())
            .spawn(move || {
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                while let Some(job) = slot.take_wait(&shutdown) {
                    let mut batch = Vec::with_capacity(TAG_BATCH_SIZE);
                    let mut last_flush = Instant::now();
                    for path in job.paths {
                        if shutdown.load(Ordering::Acquire) || job.cancel.load(Ordering::Acquire) {
                            break;
                        }
                        let info = read_track_info(&path);
                        batch.push((path, info));
                        if batch.len() >= TAG_BATCH_SIZE
                            || last_flush.elapsed() >= Duration::from_millis(TAG_BATCH_MAX_MS)
                        {
                            let items = std::mem::replace(
                                &mut batch,
                                Vec::with_capacity(TAG_BATCH_SIZE),
                            );
                            push_event(
                                &events,
                                hwnd_raw,
                                notify_msg,
                                MusicEvent::PlaylistTagsBatch {
                                    folder_serial: job.folder_serial,
                                    items,
                                },
                            );
                            last_flush = Instant::now();
                        }
                    }
                    if !batch.is_empty()
                        && !shutdown.load(Ordering::Acquire)
                        && !job.cancel.load(Ordering::Acquire)
                    {
                        push_event(
                            &events,
                            hwnd_raw,
                            notify_msg,
                            MusicEvent::PlaylistTagsBatch {
                                folder_serial: job.folder_serial,
                                items: batch,
                            },
                        );
                    }
                }
            });
    }
}

impl Drop for MusicService {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn push_event(
    events: &Arc<Mutex<VecDeque<MusicEvent>>>,
    hwnd_raw: isize,
    notify_msg: u32,
    ev: MusicEvent,
) {
    {
        let mut g = match events.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        g.push_back(ev);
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
// Spectrum job runner
// ---------------------------------------------------------------------------

struct SpectrumSink {
    analyzer: SpectrumAnalyzer,
    pending: Vec<u8>,
    pushed_first: bool,
}

fn run_spectrum_job(api: &MpvApi, job: &SpectrumJob) {
    let spec_arc = Arc::clone(&job.spectrum);
    let cancel_cb = Arc::clone(&job.cancel);
    let sink_slot = Arc::new(Mutex::new(Some(SpectrumSink {
        analyzer: SpectrumAnalyzer::new(),
        pending: Vec::with_capacity(16 * BANDS),
        pushed_first: false,
    })));
    let sink_cb = Arc::clone(&sink_slot);

    let _ = stream_pcm_over_pipe(
        api,
        &job.path,
        SPECTRUM_SAMPLE_RATE,
        job.start_secs,
        true,
        &job.cancel,
        move |pcm| {
            if cancel_cb.load(Ordering::Acquire) {
                return false;
            }
            let mut guard = match sink_cb.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            let Some(ref mut sink) = *guard else {
                return false;
            };
            let keep_going = sink.analyzer.push_pcm(pcm, &mut sink.pending);
            // Push first few frames right away (<300 ms latency), then batch every 15 frames (0.5 s).
            let threshold = if sink.pushed_first { 15 * BANDS } else { 4 * BANDS };
            if sink.pending.len() >= threshold {
                spec_arc.push(&sink.pending);
                sink.pending.clear();
                sink.pushed_first = true;
            }
            keep_going
        },
    );

    if !job.cancel.load(Ordering::Acquire) {
        let mut guard = match sink_slot.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if let Some(mut sink) = guard.take() {
            sink.analyzer.finish(&mut sink.pending);
            if !sink.pending.is_empty() {
                job.spectrum.push(&sink.pending);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Cover art discovery, LRU cache & WIC decoding
// ---------------------------------------------------------------------------

struct CoverLru {
    cap: usize,
    entries: VecDeque<(u64, Arc<CoverArt>)>,
}

impl CoverLru {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            entries: VecDeque::with_capacity(cap),
        }
    }

    fn get(&mut self, id: u64) -> Option<Arc<CoverArt>> {
        let pos = self.entries.iter().position(|(k, _)| *k == id)?;
        let item = self.entries.remove(pos)?;
        let arc = Arc::clone(&item.1);
        self.entries.push_back(item);
        Some(arc)
    }

    fn insert(&mut self, id: u64, art: Arc<CoverArt>) {
        if let Some(pos) = self.entries.iter().position(|(k, _)| *k == id) {
            self.entries.remove(pos);
        } else if self.entries.len() >= self.cap {
            self.entries.pop_front();
        }
        self.entries.push_back((id, art));
    }
}

fn decode_song_cover(
    factory: Option<&IWICImagingFactory>,
    lru: &mut CoverLru,
    song_path: &Path,
    embedded: Option<&[u8]>,
) -> Option<Arc<CoverArt>> {
    let factory = factory?;

    if let Some(raw) = embedded {
        if let Some(art) = decode_or_cached(factory, lru, raw) {
            return Some(art);
        }
    }

    let folder_file = find_folder_cover(song_path)?;
    let meta = fs::metadata(&folder_file).ok()?;
    if !meta.is_file() || meta.len() < 16 || meta.len() > MAX_COVER_FILE_BYTES {
        return None;
    }
    let raw = fs::read(&folder_file).ok()?;
    decode_or_cached(factory, lru, &raw)
}

fn decode_or_cached(
    factory: &IWICImagingFactory,
    lru: &mut CoverLru,
    raw: &[u8],
) -> Option<Arc<CoverArt>> {
    if raw.len() < 16 || raw.len() as u64 > MAX_COVER_FILE_BYTES {
        return None;
    }
    let id = content_hash(raw);
    if let Some(hit) = lru.get(id) {
        return Some(hit);
    }
    let art = Arc::new(decode_wic_cover(factory, raw, id)?);
    lru.insert(id, Arc::clone(&art));
    Some(art)
}

fn find_folder_cover(song_path: &Path) -> Option<PathBuf> {
    let dir = song_path.parent()?;
    let rd = fs::read_dir(dir).ok()?;
    let mut best: Option<((usize, usize), PathBuf)> = None;

    for entry in rd.flatten() {
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let path = entry.path();
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        let Some(name_rank) = FOLDER_COVER_NAMES
            .iter()
            .position(|&c| stem.eq_ignore_ascii_case(c))
        else {
            continue;
        };
        let Some(ext_rank) = FOLDER_COVER_EXTS
            .iter()
            .position(|&c| ext.eq_ignore_ascii_case(c))
        else {
            continue;
        };
        let rank = (name_rank, ext_rank);
        if best.as_ref().is_none_or(|(b, _)| rank < *b) {
            best = Some((rank, path));
            if rank == (0, 0) {
                break;
            }
        }
    }
    best.map(|(_, p)| p)
}

fn decode_wic_cover(factory: &IWICImagingFactory, raw: &[u8], id: u64) -> Option<CoverArt> {
    unsafe {
        let stream = factory.CreateStream().ok()?;
        stream.InitializeFromMemory(raw).ok()?;
        let decoder = factory
            .CreateDecoderFromStream(&stream, ptr::null(), WICDecodeMetadataCacheOnDemand)
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;

        let mut w = 0u32;
        let mut h = 0u32;
        frame.GetSize(&mut w, &mut h).ok()?;
        if w == 0
            || h == 0
            || w > MAX_DECODE_DIM
            || h > MAX_DECODE_DIM
            || (w as u64) * (h as u64) > MAX_DECODE_PIXELS
        {
            return None;
        }

        let (out_w, out_h, source): (u32, u32, IWICBitmapSource) =
            if w > MAX_COVER_SIDE || h > MAX_COVER_SIDE {
                let (nw, nh) = if w >= h {
                    let nh = ((h as u64 * MAX_COVER_SIDE as u64 + (w as u64 / 2)) / w as u64)
                        .clamp(1, MAX_COVER_SIDE as u64) as u32;
                    (MAX_COVER_SIDE, nh)
                } else {
                    let nw = ((w as u64 * MAX_COVER_SIDE as u64 + (h as u64 / 2)) / h as u64)
                        .clamp(1, MAX_COVER_SIDE as u64) as u32;
                    (nw, MAX_COVER_SIDE)
                };
                let scaler = factory.CreateBitmapScaler().ok()?;
                scaler
                    .Initialize(&frame, nw, nh, WICBitmapInterpolationModeFant)
                    .ok()?;
                (nw, nh, scaler.cast().ok()?)
            } else {
                (w, h, frame.cast().ok()?)
            };

        let converter = factory.CreateFormatConverter().ok()?;
        converter
            .Initialize(
                &source,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;

        let stride = out_w.checked_mul(4)?;
        let byte_len = (stride as usize).checked_mul(out_h as usize)?;
        let mut bgra = vec![0u8; byte_len];
        converter.CopyPixels(ptr::null(), stride, &mut bgra).ok()?;

        let colors = extract_cover_colors(&bgra, out_w, out_h);
        Some(CoverArt {
            id,
            width: out_w,
            height: out_h,
            bgra,
            colors,
        })
    }
}

fn content_hash(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    if h == 0 { 1 } else { h }
}
