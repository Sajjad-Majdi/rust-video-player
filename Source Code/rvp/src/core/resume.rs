use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::core::paths::{data_dir, normalize_path_key, write_atomic};

pub const RESUME_VERSION: u32 = 1;
pub const RESUME_FILE_NAME: &str = "resume.json";
pub const RESUME_MIN_SECONDS: f64 = 15.0;
pub const RESUME_MAX_RATIO: f64 = 0.95;
pub const RESUME_MAX_ENTRIES: usize = 500;
pub const RESUME_SAVE_INTERVAL_SECS: f64 = 10.0;
/// Audio shorter than 15 minutes always starts at 0 and never enters "Continue watching".
pub const MUSIC_RESUME_MIN_DURATION: f64 = 15.0 * 60.0;

/// True when a playback position is eligible to be stored and resumed.
pub fn should_resume(position: f64, duration: f64) -> bool {
    if !position.is_finite() || !duration.is_finite() || duration <= 0.0 {
        return false;
    }
    position >= RESUME_MIN_SECONDS && (position / duration) <= RESUME_MAX_RATIO
}

/// True when `position`/`duration` is eligible for resume given whether the file is music.
pub fn should_resume_media(position: f64, duration: f64, is_music: bool) -> bool {
    if is_music && (!duration.is_finite() || duration < MUSIC_RESUME_MIN_DURATION) {
        return false;
    }
    should_resume(position, duration)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResumeEntry {
    pub path_key: String,
    pub display_path: String,
    pub file_size: u64,
    pub position: f64,
    pub duration: f64,
    #[serde(default, alias = "updated_unix")]
    pub updated_at: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct ResumeFile {
    version: u32,
    entries: Vec<ResumeEntry>,
}

#[derive(Debug, Clone)]
pub struct ResumeStore {
    path: PathBuf,
    entries: Vec<ResumeEntry>,
    dirty: bool,
}

impl ResumeStore {
    pub fn load_default() -> Self {
        Self::load_from_dir(&data_dir())
    }

    pub fn load_from_dir(dir: &Path) -> Self {
        Self::load_from_path(dir.join(RESUME_FILE_NAME))
    }

    pub fn load_from_path(path: PathBuf) -> Self {
        let mut entries = crate::core::shared::read(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<ResumeFile>(&text).ok())
            .map(|f| f.entries)
            .unwrap_or_default();

        entries.retain(|e| !e.path_key.is_empty() && should_resume(e.position, e.duration));
        trim_to_cap(&mut entries, RESUME_MAX_ENTRIES);

        Self {
            path,
            entries,
            dirty: false,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn entries(&self) -> &[ResumeEntry] {
        &self.entries
    }

    /// Return entries ordered newest-first by `updated_at` (with later insertions winning ties).
    pub fn recent_entries_newest_first(&self) -> Vec<&ResumeEntry> {
        let mut indexed: Vec<(usize, &ResumeEntry)> = self.entries.iter().enumerate().collect();
        indexed.sort_by(|(ia, a), (ib, b)| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| ib.cmp(ia))
        });
        indexed.into_iter().map(|(_, e)| e).collect()
    }

    /// Look up a saved resume position matching both normalized path and file size.
    pub fn lookup(&self, path: &Path, file_size: u64) -> Option<f64> {
        self.lookup_for_media(path, file_size, false)
    }

    /// Look up a saved resume position, enforcing the 15-minute minimum duration for music.
    pub fn lookup_for_media(&self, path: &Path, file_size: u64, is_music: bool) -> Option<f64> {
        let key = normalize_path_key(path);
        self.entries
            .iter()
            .find(|e| e.path_key == key && e.file_size == file_size)
            .filter(|e| should_resume_media(e.position, e.duration, is_music))
            .map(|e| e.position)
    }

    /// Record or clear a resume entry using the current wall-clock timestamp.
    pub fn record(&mut self, path: &Path, file_size: u64, position: f64, duration: f64) {
        self.record_at(path, file_size, position, duration, unix_now_secs());
    }

    /// Record or clear a resume entry with an explicit timestamp (deterministic for tests).
    pub fn record_at(
        &mut self,
        path: &Path,
        file_size: u64,
        position: f64,
        duration: f64,
        now_unix: u64,
    ) {
        if !position.is_finite() || !duration.is_finite() || duration <= 0.0 {
            return;
        }
        let key = normalize_path_key(path);

        if !should_resume(position, duration) {
            let before = self.entries.len();
            self.entries
                .retain(|e| !(e.path_key == key && e.file_size == file_size));
            if self.entries.len() != before {
                self.dirty = true;
            }
            return;
        }

        // Remove any prior entry for this file so the updated one sits at the newest tail.
        self.entries
            .retain(|e| !(e.path_key == key && e.file_size == file_size));

        self.entries.push(ResumeEntry {
            path_key: key,
            display_path: path.to_string_lossy().into_owned(),
            file_size,
            position,
            duration,
            updated_at: now_unix,
        });

        trim_to_cap(&mut self.entries, RESUME_MAX_ENTRIES);
        self.dirty = true;
    }

    /// Explicitly remove the resume entry for `(path, file_size)` (e.g. on EOF).
    pub fn clear(&mut self, path: &Path, file_size: u64) {
        let key = normalize_path_key(path);
        let before = self.entries.len();
        self.entries
            .retain(|e| !(e.path_key == key && e.file_size == file_size));
        if self.entries.len() != before {
            self.dirty = true;
        }
    }

    /// Remove all entries matching `path` regardless of file size (used by `RemoveRecent` and pruning).
    pub fn remove_by_path(&mut self, path: &Path) -> bool {
        let key = normalize_path_key(path);
        let before = self.entries.len();
        self.entries.retain(|e| e.path_key != key);
        let removed = self.entries.len() != before;
        if removed {
            self.dirty = true;
        }
        removed
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Serialize to JSON bytes if dirty and clear the dirty flag (for async background disk writes).
    pub fn take_dirty_bytes(&mut self) -> io::Result<Option<Vec<u8>>> {
        if !self.dirty {
            return Ok(None);
        }
        trim_to_cap(&mut self.entries, RESUME_MAX_ENTRIES);
        let payload = ResumeFile {
            version: RESUME_VERSION,
            entries: self.entries.clone(),
        };
        let json = serde_json::to_vec_pretty(&payload)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        self.dirty = false;
        Ok(Some(json))
    }

    pub fn save_if_dirty(&mut self) -> io::Result<()> {
        if !self.dirty {
            return Ok(());
        }
        self.save()
    }

    pub fn save(&mut self) -> io::Result<()> {
        trim_to_cap(&mut self.entries, RESUME_MAX_ENTRIES);
        let payload = ResumeFile {
            version: RESUME_VERSION,
            entries: self.entries.clone(),
        };
        let json = serde_json::to_vec_pretty(&payload)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        write_atomic(&self.path, &json)?;
        self.dirty = false;
        Ok(())
    }
}

/// Drops the oldest entries when count exceeds `cap`.
/// Uses a stable ascending sort by `updated_at` so equal timestamps preserve insertion age.
fn trim_to_cap(entries: &mut Vec<ResumeEntry>, cap: usize) {
    if entries.len() <= cap {
        return;
    }
    entries.sort_by_key(|e| e.updated_at);
    let excess = entries.len() - cap;
    entries.drain(0..excess);
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Tracks periodic ~10 s resume flushes without coupling to Win32 timers.
#[derive(Debug, Clone, Copy)]
pub struct PeriodicSaver {
    interval_secs: f64,
    last_saved_at: Option<f64>,
}

impl Default for PeriodicSaver {
    fn default() -> Self {
        Self::new(RESUME_SAVE_INTERVAL_SECS)
    }
}

impl PeriodicSaver {
    pub fn new(interval_secs: f64) -> Self {
        Self {
            interval_secs,
            last_saved_at: None,
        }
    }

    pub fn reset(&mut self, now_secs: f64) {
        self.last_saved_at = Some(now_secs);
    }

    pub fn should_save(&self, now_secs: f64) -> bool {
        match self.last_saved_at {
            None => true,
            Some(prev) => now_secs - prev >= self.interval_secs,
        }
    }

    pub fn mark_saved(&mut self, now_secs: f64) {
        self.last_saved_at = Some(now_secs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn make_temp_dir(label: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "rvp_resume_test_{}_{}_{}",
            label,
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn enforces_min_15s_and_max_95_percent_and_clears_when_finished() {
        let dir = make_temp_dir("bounds");
        let mut store = ResumeStore::load_from_dir(&dir);
        let p = Path::new(r"D:\Videos\movie.mkv");

        store.record_at(p, 1000, 14.9, 1000.0, 10);
        assert_eq!(store.lookup(p, 1000), None);

        store.record_at(p, 1000, 120.0, 1000.0, 20);
        assert_eq!(store.lookup(p, 1000), Some(120.0));
        assert_eq!(store.lookup(p, 2000), None);

        store.record_at(p, 1000, 960.0, 1000.0, 30);
        assert_eq!(store.lookup(p, 1000), None);
        assert!(store.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn caps_at_500_entries_dropping_oldest() {
        let dir = make_temp_dir("cap");
        let mut store = ResumeStore::load_from_dir(&dir);

        for i in 0..510u64 {
            let path = PathBuf::from(format!(r"C:\Videos\vid_{i}.mkv"));
            store.record_at(&path, 5000 + i, 60.0, 600.0, 1_000 + i);
        }

        assert_eq!(store.len(), RESUME_MAX_ENTRIES);
        for i in 0..10u64 {
            let path = PathBuf::from(format!(r"C:\Videos\vid_{i}.mkv"));
            assert_eq!(store.lookup(&path, 5000 + i), None);
        }
        for i in 10..510u64 {
            let path = PathBuf::from(format!(r"C:\Videos\vid_{i}.mkv"));
            assert_eq!(store.lookup(&path, 5000 + i), Some(60.0));
        }

        store.save().unwrap();
        let reloaded = ResumeStore::load_from_dir(&dir);
        assert_eq!(reloaded.len(), RESUME_MAX_ENTRIES);
        assert_eq!(
            reloaded.lookup(Path::new(r"C:\Videos\vid_509.mkv"), 5509),
            Some(60.0)
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recents_sorted_newest_first_and_remove_by_path_works() {
        let dir = make_temp_dir("recents");
        let mut store = ResumeStore::load_from_dir(&dir);
        let a = Path::new(r"C:\V\a.mkv");
        let b = Path::new(r"C:\V\b.mkv");
        let c = Path::new(r"C:\V\c.mkv");

        store.record_at(a, 100, 30.0, 300.0, 100);
        store.record_at(b, 200, 40.0, 300.0, 300);
        store.record_at(c, 300, 50.0, 300.0, 200);

        let ordered: Vec<&str> = store
            .recent_entries_newest_first()
            .iter()
            .map(|e| e.display_path.as_str())
            .collect();
        assert_eq!(ordered, vec![r"C:\V\b.mkv", r"C:\V\c.mkv", r"C:\V\a.mkv"]);

        assert!(store.remove_by_path(c));
        assert!(!store.remove_by_path(c));
        assert_eq!(store.len(), 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn periodic_saver_throttles_to_10_seconds() {
        let mut saver = PeriodicSaver::default();
        assert!(saver.should_save(0.0));
        saver.mark_saved(100.0);
        assert!(!saver.should_save(105.0));
        assert!(!saver.should_save(109.9));
        assert!(saver.should_save(110.0));
    }
}
