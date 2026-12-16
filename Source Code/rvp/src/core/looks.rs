//! How each film was watched last: picture size and speed. Only films that differ from the normal way are kept.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::core::command::{clamp_speed, clamp_video_scale};
use crate::core::paths::normalize_path_key;
use crate::core::settings::VIDEO_FITS;

pub const LOOKS_FILE_NAME: &str = "looks.json";
const MAX_ENTRIES: usize = 500;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FilmLook {
    /// One of `VIDEO_FITS`.
    pub fit: String,
    pub zoom: f64,
    pub width: f64,
    pub height: f64,
    pub speed: f64,
}

impl Default for FilmLook {
    fn default() -> Self {
        Self { fit: VIDEO_FITS[0].into(), zoom: 1.0, width: 1.0, height: 1.0, speed: 1.0 }
    }
}

impl FilmLook {
    fn clean(mut self) -> Self {
        if !VIDEO_FITS.contains(&self.fit.as_str()) {
            self.fit = VIDEO_FITS[0].into();
        }
        for v in [&mut self.zoom, &mut self.width, &mut self.height] {
            *v = clamp_video_scale(*v);
        }
        self.speed = clamp_speed(self.speed);
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    path_key: String,
    #[serde(flatten)]
    look: FilmLook,
    #[serde(default)]
    updated_at: u64,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct File {
    version: u32,
    entries: Vec<Entry>,
}

#[derive(Debug, Clone)]
pub struct LookStore {
    path: PathBuf,
    entries: Vec<Entry>,
    dirty: bool,
}

impl LookStore {
    pub fn load_from_dir(dir: &Path) -> Self {
        let path = dir.join(LOOKS_FILE_NAME);
        let file: File = crate::core::shared::read(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let entries = file.entries.into_iter().filter(|e| !e.path_key.is_empty()).map(|e| Entry { look: e.look.clean(), ..e }).collect();
        Self { path, entries, dirty: false }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The normal way for a film that is not known.
    pub fn lookup(&self, film: &Path) -> FilmLook {
        let key = normalize_path_key(film);
        self.entries.iter().find(|e| e.path_key == key).map(|e| e.look.clone()).unwrap_or_default()
    }

    /// True when something changed.
    pub fn record(&mut self, film: &Path, look: FilmLook) -> bool {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        self.record_at(film, look, now)
    }

    fn record_at(&mut self, film: &Path, look: FilmLook, now: u64) -> bool {
        let (key, look) = (normalize_path_key(film), look.clean());
        if key.is_empty() || self.lookup(film) == look {
            return false;
        }
        self.entries.retain(|e| e.path_key != key);
        if look != FilmLook::default() {
            self.entries.push(Entry { path_key: key, look, updated_at: now });
        }
        if self.entries.len() > MAX_ENTRIES {
            self.entries.sort_by_key(|e| e.updated_at);
            self.entries.drain(..self.entries.len() - MAX_ENTRIES);
        }
        self.dirty = true;
        true
    }

    /// JSON for the disk thread, when something changed since the last time.
    pub fn take_dirty_bytes(&mut self) -> io::Result<Option<Vec<u8>>> {
        if !self.dirty {
            return Ok(None);
        }
        let json = serde_json::to_vec_pretty(&File { version: 1, entries: self.entries.clone() }).map_err(io::Error::other)?;
        self.dirty = false;
        Ok(Some(json))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn each_film_keeps_its_own_picture_and_speed() {
        let dir = std::env::temp_dir().join(format!("rvp_looks_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mut s = LookStore::load_from_dir(&dir);
        let (a, b) = (Path::new(r"D:\Movies\a.mkv"), Path::new(r"D:\Movies\b.mkv"));
        let look = FilmLook { fit: "stretch".into(), zoom: 1.1234, width: 0.9, height: 1.0, speed: 1.3 };
        assert!(s.record_at(a, look.clone(), 1));
        assert!(!s.record_at(a, look.clone(), 2), "nothing new");
        let json = s.take_dirty_bytes().unwrap().unwrap();
        fs::write(s.path(), json).unwrap();
        assert!(s.take_dirty_bytes().unwrap().is_none());
        let mut s = LookStore::load_from_dir(&dir);
        assert_eq!(s.lookup(Path::new(r"d:\movies\A.mkv")), look);
        assert_eq!(s.lookup(b), FilmLook::default());
        // Back to normal: nothing is kept.
        assert!(s.record_at(a, FilmLook::default(), 3) && s.entries.is_empty());
        // The oldest ones go.
        for i in 0..MAX_ENTRIES as u64 + 5 {
            s.record_at(Path::new(&format!(r"C:\v\{i}.mkv")), look.clone(), 10 + i);
        }
        assert_eq!(s.entries.len(), MAX_ENTRIES);
        assert_eq!(s.lookup(Path::new(r"C:\v\4.mkv")), FilmLook::default());
        assert_eq!(s.lookup(Path::new(r"C:\v\5.mkv")), look);
        // A damaged file or a foreign value does no harm.
        fs::write(dir.join(LOOKS_FILE_NAME), r#"{"entries":[{"path_key":"x","fit":"odd","zoom":99}]}"#).unwrap();
        let e = LookStore::load_from_dir(&dir).entries.remove(0).look;
        assert_eq!((e.fit.as_str(), e.zoom, e.speed), ("fit", 2.0, 1.0));
        let _ = fs::remove_dir_all(&dir);
    }
}
