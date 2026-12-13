//! Online subtitle search, download, suggestion and audio auto-sync worker coordinator.

pub mod keys;
pub mod net;
pub mod providers;
pub mod sync;

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::core::command::SubSlot;
use crate::core::paths::{display_title, normalize_path_key};
use crate::core::release::{parse_release, MatchKind};
use crate::subs::keys::ProviderKeys;
use crate::subs::providers::{normalize_iso_lang, normalize_langs, HitRecord, SearchOutcome};
use crate::subs::sync::SyncError;

pub const SUGGESTION_MIN_DURATION_SECS: f64 = 15.0 * 60.0;

#[derive(Debug, Clone)]
pub struct CachedSearch {
    pub hits: Vec<HitRecord>,
    pub notes: Vec<String>,
}

#[derive(Debug)]
pub enum SubsEvent {
    SearchDone {
        serial: u64,
        quiet: bool,
        cache_key: (String, Vec<String>),
        first_lang: String,
        hits: Vec<HitRecord>,
        notes: Vec<String>,
        /// Languages that are still searched; empty in the last event of a search.
        pending: Vec<String>,
        done: bool,
    },
    SearchFailed {
        serial: u64,
        quiet: bool,
        error: String,
    },
    DownloadDone {
        serial: u64,
        key: String,
        slot: SubSlot,
        saved_path: PathBuf,
        needs_sync: bool,
    },
    DownloadFailed {
        serial: u64,
        error: String,
    },
    SyncProgress {
        serial: u64,
        slot: SubSlot,
        fraction: f32,
        matching: bool,
    },
    SyncDone {
        serial: u64,
        slot: SubSlot,
        sub_path: PathBuf,
        summary: String,
    },
    SyncFailed {
        serial: u64,
        slot: SubSlot,
        error: String,
    },
}

pub struct SubsService {
    hwnd_raw: isize,
    notify_msg: u32,
    data_dir: PathBuf,
    keys: ProviderKeys,
    events: Arc<Mutex<VecDeque<(u64, SubsEvent)>>>,
    search_gen: u64,
    download_gen: u64,
    sync_gen: u64,
    search_cancel: Option<Arc<AtomicBool>>,
    download_cancel: Option<Arc<AtomicBool>>,
    sync_cancel: Option<Arc<AtomicBool>>,
    active_hits: Vec<HitRecord>,
    search_cache: HashMap<(String, Vec<String>), CachedSearch>,
}

impl SubsService {
    pub fn new(hwnd: HWND, notify_msg: u32, data_dir: PathBuf) -> Self {
        let keys = ProviderKeys::load(&data_dir);
        Self {
            hwnd_raw: hwnd.0 as isize,
            notify_msg,
            data_dir,
            keys,
            events: Arc::new(Mutex::new(VecDeque::new())),
            search_gen: 0,
            download_gen: 0,
            sync_gen: 0,
            search_cancel: None,
            download_cancel: None,
            sync_cancel: None,
            active_hits: Vec::new(),
            search_cache: HashMap::new(),
        }
    }

    pub fn drain_events(&self) -> Vec<SubsEvent> {
        let mut guard = match self.events.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard
            .drain(..)
            .filter_map(|(job_gen, ev)| {
                let want = match &ev {
                    SubsEvent::SearchDone { .. } | SubsEvent::SearchFailed { .. } => self.search_gen,
                    SubsEvent::DownloadDone { .. } | SubsEvent::DownloadFailed { .. } => self.download_gen,
                    SubsEvent::SyncProgress { .. }
                    | SubsEvent::SyncDone { .. }
                    | SubsEvent::SyncFailed { .. } => self.sync_gen,
                };
                (job_gen == want).then_some(ev)
            })
            .collect()
    }

    pub fn cancel_all(&mut self) {
        self.search_gen = self.search_gen.wrapping_add(1);
        self.download_gen = self.download_gen.wrapping_add(1);
        self.sync_gen = self.sync_gen.wrapping_add(1);
        if let Some(c) = self.search_cancel.take() {
            c.store(true, Ordering::Release);
        }
        if let Some(c) = self.download_cancel.take() {
            c.store(true, Ordering::Release);
        }
        if let Some(c) = self.sync_cancel.take() {
            c.store(true, Ordering::Release);
        }
    }

    pub fn cancel_sync(&mut self) {
        self.sync_gen = self.sync_gen.wrapping_add(1);
        if let Some(c) = self.sync_cancel.take() {
            c.store(true, Ordering::Release);
        }
    }

    pub fn clear_active_hits(&mut self) {
        self.active_hits.clear();
    }

    pub fn set_active_hits(&mut self, hits: Vec<HitRecord>) {
        self.active_hits = hits;
    }

    pub fn cache_key(video_path: &Path, langs: &[String]) -> (String, Vec<String>) {
        (normalize_path_key(video_path), normalize_langs(langs))
    }

    pub fn cached_search(&self, video_path: &Path, langs: &[String]) -> Option<&CachedSearch> {
        let key = Self::cache_key(video_path, langs);
        self.search_cache.get(&key)
    }

    pub fn put_cache(&mut self, key: (String, Vec<String>), entry: CachedSearch) {
        self.search_cache.insert(key, entry);
    }

    pub fn invalidate_cache(&mut self, video_path: &Path, langs: &[String]) {
        let key = Self::cache_key(video_path, langs);
        self.search_cache.remove(&key);
    }

    pub fn start_search(
        &mut self,
        serial: u64,
        video_path: &Path,
        langs: &[String],
        quiet: bool,
    ) -> Result<(), String> {
        if let Some(prev) = self.search_cancel.take() {
            prev.store(true, Ordering::Release);
        }
        self.search_gen = self.search_gen.wrapping_add(1);
        let job_gen = self.search_gen;

        let cancel = Arc::new(AtomicBool::new(false));
        self.search_cancel = Some(Arc::clone(&cancel));

        let norm_langs = normalize_langs(langs);
        let first_lang = norm_langs[0].clone();
        let cache_key = (normalize_path_key(video_path), norm_langs.clone());
        let stem = display_title(video_path);
        let video_rel = parse_release(&stem);
        let keys = self.keys.clone();
        let events = Arc::clone(&self.events);
        let hwnd_raw = self.hwnd_raw;
        let notify_msg = self.notify_msg;

        let _ = thread::Builder::new()
            .name("rvp-sub-search".into())
            .spawn(move || {
                let event = |o: SearchOutcome, done: bool| SubsEvent::SearchDone {
                    serial,
                    quiet,
                    cache_key: cache_key.clone(),
                    first_lang: first_lang.clone(),
                    hits: o.hits,
                    notes: o.notes,
                    pending: o.pending,
                    done,
                };
                let partial = |o: SearchOutcome| {
                    if !quiet {
                        push_and_notify(&events, hwnd_raw, notify_msg, job_gen, event(o, false));
                    }
                };
                let res = providers::search_all(&video_rel, &norm_langs, &keys, &cancel, &partial);
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                let ev = match res {
                    Ok(outcome) => event(outcome, true),
                    Err(error) => SubsEvent::SearchFailed {
                        serial,
                        quiet,
                        error,
                    },
                };
                push_and_notify(&events, hwnd_raw, notify_msg, job_gen, ev);
            });

        Ok(())
    }

    pub fn start_download(
        &mut self,
        serial: u64,
        index: usize,
        slot: SubSlot,
        video_path: &Path,
    ) -> Result<(), String> {
        let hit = self
            .active_hits
            .get(index)
            .cloned()
            .ok_or_else(|| "Selected subtitle is no longer available.".to_string())?;

        if let Some(prev) = self.download_cancel.take() {
            prev.store(true, Ordering::Release);
        }
        self.download_gen = self.download_gen.wrapping_add(1);
        let job_gen = self.download_gen;
        let cancel = Arc::new(AtomicBool::new(false));
        self.download_cancel = Some(Arc::clone(&cancel));

        let video_path = video_path.to_path_buf();
        let video_rel = parse_release(&display_title(&video_path));
        let data_dir = self.data_dir.clone();
        let keys = self.keys.clone();
        let needs_sync = hit.match_kind != MatchKind::ExactRelease;
        let events = Arc::clone(&self.events);
        let hwnd_raw = self.hwnd_raw;
        let notify_msg = self.notify_msg;

        let _ = thread::Builder::new()
            .name("rvp-sub-dl".into())
            .spawn(move || {
                let res = providers::download_and_save(
                    &hit,
                    &video_path,
                    &video_rel,
                    &data_dir,
                    &keys,
                    &cancel,
                );
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                let ev = match res {
                    Ok(saved_path) => SubsEvent::DownloadDone {
                        serial,
                        key: hit.view.key.clone(),
                        slot,
                        saved_path,
                        needs_sync,
                    },
                    Err(error) => SubsEvent::DownloadFailed { serial, error },
                };
                push_and_notify(&events, hwnd_raw, notify_msg, job_gen, ev);
            });

        Ok(())
    }

    pub fn start_sync(
        &mut self,
        serial: u64,
        slot: SubSlot,
        video_path: &Path,
        sub_path: &Path,
        audio_track_id: Option<i64>,
        known_duration: f64,
    ) {
        if let Some(prev) = self.sync_cancel.take() {
            prev.store(true, Ordering::Release);
        }
        self.sync_gen = self.sync_gen.wrapping_add(1);
        let job_gen = self.sync_gen;
        let cancel = Arc::new(AtomicBool::new(false));
        self.sync_cancel = Some(Arc::clone(&cancel));

        let video_path = video_path.to_path_buf();
        let sub_path = sub_path.to_path_buf();
        let data_dir = self.data_dir.clone();
        let events = Arc::clone(&self.events);
        let hwnd_raw = self.hwnd_raw;
        let notify_msg = self.notify_msg;

        let _ = thread::Builder::new()
            .name("rvp-sub-sync".into())
            .spawn(move || {
                let throttle = Mutex::new((
                    -1.0f32,
                    false,
                    Instant::now() - Duration::from_secs(1),
                ));
                let on_progress = |fraction: f32, matching: bool| {
                    if cancel.load(Ordering::Acquire) {
                        return;
                    }
                    let mut st = match throttle.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    let phase_changed = st.1 != matching;
                    let delta = (fraction - st.0).abs();
                    if phase_changed
                        || delta >= 0.02
                        || st.2.elapsed() >= Duration::from_millis(80)
                    {
                        *st = (fraction, matching, Instant::now());
                        drop(st);
                        push_and_notify(
                            &events,
                            hwnd_raw,
                            notify_msg,
                            job_gen,
                            SubsEvent::SyncProgress {
                                serial,
                                slot,
                                fraction: fraction.clamp(0.0, 1.0),
                                matching,
                            },
                        );
                    }
                };

                let res = sync::run_auto_sync(
                    &video_path,
                    &sub_path,
                    audio_track_id,
                    known_duration,
                    &data_dir,
                    &cancel,
                    &on_progress,
                );
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                let ev = match res {
                    Ok(done) => SubsEvent::SyncDone {
                        serial,
                        slot,
                        sub_path,
                        summary: done.summary,
                    },
                    Err(SyncError::Cancelled) => return,
                    Err(SyncError::Failed(error)) => SubsEvent::SyncFailed {
                        serial,
                        slot,
                        error,
                    },
                };
                push_and_notify(&events, hwnd_raw, notify_msg, job_gen, ev);
            });
    }

    pub fn undo_sync(&self, sub_path: &Path) -> Result<(), String> {
        sync::restore_backup(sub_path, &self.data_dir)
    }

    pub fn has_backup(&self, sub_path: &Path) -> bool {
        sync::has_backup(sub_path, &self.data_dir)
    }
}

impl Drop for SubsService {
    fn drop(&mut self) {
        self.cancel_all();
    }
}

fn push_and_notify(
    events: &Arc<Mutex<VecDeque<(u64, SubsEvent)>>>,
    hwnd_raw: isize,
    notify_msg: u32,
    job_gen: u64,
    ev: SubsEvent,
) {
    {
        let mut guard = match events.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.push_back((job_gen, ev));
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

/// Returns the first preferred language if this file qualifies for a quiet online subtitle search.
pub fn should_suggest_for_video(
    video_path: &Path,
    duration_secs: f64,
    preferred_langs: &[String],
    existing_sub_langs: &[Option<String>],
) -> Option<String> {
    if !duration_secs.is_finite() || duration_secs < SUGGESTION_MIN_DURATION_SECS {
        return None;
    }
    let stem = display_title(video_path);
    let rel = parse_release(&stem);
    if rel.title.trim().is_empty() {
        return None;
    }
    let looks_like_film_or_ep = rel.year.is_some()
        || rel.season.is_some()
        || rel.resolution.is_some()
        || rel.source.is_some();
    if !looks_like_film_or_ep {
        return None;
    }

    let first_lang = normalize_langs(preferred_langs).into_iter().next()?;
    let already_has = existing_sub_langs.iter().any(|opt| {
        opt.as_deref()
            .map(|l| normalize_iso_lang(l) == first_lang)
            .unwrap_or(false)
    });
    if already_has {
        return None;
    }
    Some(first_lang)
}

/// Find the best hit for `first_lang`; return its index only when it is ExactRelease or SameQuality.
pub fn pick_suggestion_index(hits: &[HitRecord], first_lang: &str) -> Option<usize> {
    let (idx, hit) = hits
        .iter()
        .enumerate()
        .find(|(_, h)| h.view.lang.eq_ignore_ascii_case(first_lang))?;
    match hit.match_kind {
        MatchKind::ExactRelease | MatchKind::SameQuality => Some(idx),
        MatchKind::TitleOnly => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subs::providers::ProviderKind;
    use crate::ui_api::HitView;

    #[test]
    fn suggestion_gate_checks_duration_release_tags_and_existing_subs() {
        let film = Path::new(r"C:\Movies\Dune.2021.1080p.WEB-DL.mkv");
        let clip = Path::new(r"C:\Videos\holiday_clip.mp4");

        // Short video (< 15 min): no suggestion
        assert_eq!(
            should_suggest_for_video(film, 600.0, &["fa".into()], &[]),
            None
        );
        // Home clip (no year/SxxEyy/resolution/source): no suggestion
        assert_eq!(
            should_suggest_for_video(clip, 1800.0, &["fa".into()], &[]),
            None
        );
        // Already has Persian sub: no suggestion
        assert_eq!(
            should_suggest_for_video(film, 1800.0, &["fa".into(), "en".into()], &[Some("per".into())]),
            None
        );
        // Has only English sub, prefers Persian first: suggest Persian!
        assert_eq!(
            should_suggest_for_video(film, 1800.0, &["fa".into(), "en".into()], &[Some("eng".into())]),
            Some("fa".into())
        );
    }

    #[test]
    fn picks_only_exact_or_same_quality_for_first_language() {
        let mk = |lang: &str, kind: MatchKind| HitRecord {
            view: HitView {
                key: String::new(),
                release: "r".into(),
                lang: lang.into(),
                match_kind: match kind {
                    MatchKind::ExactRelease => 0,
                    MatchKind::SameQuality => 1,
                    MatchKind::TitleOnly => 2,
                },
                provider: "SubDL".into(),
                hearing_impaired: false,
                downloads: None,
            },
            provider_kind: ProviderKind::SubDL,
            download_ref: "/a.zip".into(),
            match_kind: kind,
            score: 0.9,
            auto: false,
            alt: None,
        };

        let hits = vec![
            mk("en", MatchKind::ExactRelease),
            mk("fa", MatchKind::SameQuality),
        ];
        assert_eq!(pick_suggestion_index(&hits, "fa"), Some(1));

        let weak = vec![
            mk("en", MatchKind::ExactRelease),
            mk("fa", MatchKind::TitleOnly),
        ];
        assert_eq!(pick_suggestion_index(&weak, "fa"), None);
    }
}
