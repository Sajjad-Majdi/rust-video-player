use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::core::command::clamp_volume;
use crate::core::paths::{data_dir, normalize_path_key, write_atomic};

pub const VOLUME_VERSION: u32 = 1;
pub const VOLUME_FILE_NAME: &str = "volumes.json";
pub const VOLUME_MAX_ENTRIES: usize = 500;
pub const DEFAULT_APP_VOLUME: f64 = 100.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VolumeEntry {
    pub path_key: String,
    pub volume: f64,
    #[serde(default)]
    pub updated_at: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct VolumeFile {
    version: u32,
    entries: Vec<VolumeEntry>,
}

/// Persists per-video volume overrides separately from the fixed default app volume.
#[derive(Debug, Clone)]
pub struct VolumeStore {
    path: PathBuf,
    entries: Vec<VolumeEntry>,
    dirty: bool,
}

impl VolumeStore {
    pub fn load_default() -> Self {
        Self::load_from_dir(&data_dir())
    }

    pub fn load_from_dir(dir: &Path) -> Self {
        Self::load_from_path(dir.join(VOLUME_FILE_NAME))
    }

    pub fn load_from_path(path: PathBuf) -> Self {
        let mut entries = crate::core::shared::read(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<VolumeFile>(&text).ok())
            .map(|f| f.entries)
            .unwrap_or_default();

        entries.retain(|e| !e.path_key.is_empty() && e.volume.is_finite());
        for e in &mut entries {
            e.volume = clamp_volume(e.volume);
        }
        trim_to_cap(&mut entries, VOLUME_MAX_ENTRIES);

        Self {
            path,
            entries,
            dirty: false,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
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

    /// Look up a saved per-video volume override for `path`.
    pub fn lookup(&self, path: &Path) -> Option<f64> {
        let key = normalize_path_key(path);
        self.entries
            .iter()
            .find(|e| e.path_key == key)
            .map(|e| clamp_volume(e.volume))
    }

    /// Record or clear a per-video volume override using the current wall-clock timestamp.
    pub fn record(&mut self, path: &Path, volume: f64, default_volume: f64) {
        self.record_at(path, volume, default_volume, unix_now_secs());
    }

    /// Record or clear a per-video volume override with an explicit timestamp.
    /// When `volume` matches `default_volume`, any prior override is removed.
    pub fn record_at(&mut self, path: &Path, volume: f64, default_volume: f64, now_unix: u64) {
        let key = normalize_path_key(path);
        if key.is_empty() {
            return;
        }
        let vol = clamp_volume(volume);
        let def = clamp_volume(default_volume);

        if (vol - def).abs() < 0.5 {
            let before = self.entries.len();
            self.entries.retain(|e| e.path_key != key);
            if self.entries.len() != before {
                self.dirty = true;
            }
            return;
        }

        if let Some(existing) = self.entries.iter().find(|e| e.path_key == key) {
            if (existing.volume - vol).abs() < 0.5 {
                return;
            }
        }

        self.entries.retain(|e| e.path_key != key);
        self.entries.push(VolumeEntry {
            path_key: key,
            volume: vol,
            updated_at: now_unix,
        });
        trim_to_cap(&mut self.entries, VOLUME_MAX_ENTRIES);
        self.dirty = true;
    }

    /// Serialize to JSON bytes if dirty and clear the dirty flag (for background disk writes).
    pub fn take_dirty_bytes(&mut self) -> io::Result<Option<Vec<u8>>> {
        if !self.dirty {
            return Ok(None);
        }
        trim_to_cap(&mut self.entries, VOLUME_MAX_ENTRIES);
        let payload = VolumeFile {
            version: VOLUME_VERSION,
            entries: self.entries.clone(),
        };
        let json = serde_json::to_vec_pretty(&payload)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        self.dirty = false;
        Ok(Some(json))
    }

    pub fn save(&mut self) -> io::Result<()> {
        trim_to_cap(&mut self.entries, VOLUME_MAX_ENTRIES);
        let payload = VolumeFile {
            version: VOLUME_VERSION,
            entries: self.entries.clone(),
        };
        let json = serde_json::to_vec_pretty(&payload)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        write_atomic(&self.path, &json)?;
        self.dirty = false;
        Ok(())
    }
}

fn trim_to_cap(entries: &mut Vec<VolumeEntry>, cap: usize) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn make_temp_dir(label: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "rvp_volume_test_{}_{}_{}",
            label,
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn stores_per_video_override_and_clears_when_back_to_default() {
        let dir = make_temp_dir("per_video");
        let mut store = VolumeStore::load_from_dir(&dir);
        let a = Path::new(r"D:\Movies\quiet.mkv");
        let b = Path::new(r"D:\Movies\normal.mkv");

        assert_eq!(store.lookup(a), None);
        assert_eq!(store.lookup(b), None);

        store.record_at(a, 135.0, 100.0, 10);
        assert_eq!(store.lookup(a), Some(135.0));
        assert_eq!(store.lookup(b), None);

        store.save().unwrap();
        let mut reloaded = VolumeStore::load_from_dir(&dir);
        assert_eq!(reloaded.lookup(a), Some(135.0));
        assert_eq!(reloaded.lookup(b), None);

        // Returning to default clears the override.
        reloaded.record_at(a, 100.0, 100.0, 20);
        assert_eq!(reloaded.lookup(a), None);
        assert!(reloaded.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn caps_at_max_entries_dropping_oldest() {
        let dir = make_temp_dir("cap");
        let mut store = VolumeStore::load_from_dir(&dir);

        for i in 0..(VOLUME_MAX_ENTRIES as u64 + 10) {
            let p = PathBuf::from(format!(r"C:\Videos\clip_{i}.mkv"));
            store.record_at(&p, 125.0, 100.0, 1000 + i);
        }

        assert_eq!(store.len(), VOLUME_MAX_ENTRIES);
        assert_eq!(store.lookup(Path::new(r"C:\Videos\clip_0.mkv")), None);
        assert_eq!(store.lookup(Path::new(r"C:\Videos\clip_509.mkv")), Some(125.0));

        let _ = fs::remove_dir_all(&dir);
    }
}
