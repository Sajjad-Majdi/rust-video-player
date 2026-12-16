use std::cmp::Ordering;
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::core::paths::{is_audio_path, is_video_path, normalize_path_key, write_atomic};

pub const PLAYLIST_ORDER_VERSION: u32 = 1;
pub const PLAYLIST_ORDER_FILE_NAME: &str = "playlist_orders.json";
pub const PLAYLIST_ORDER_MAX_FOLDERS: usize = 50;

/// Natural, case-insensitive string comparator (`"ep2"` < `"ep10"`).
/// Handles arbitrary-length integers without overflow and provides a strict total order.
pub fn natural_cmp_ci(a: &str, b: &str) -> Ordering {
    let mut ai = a.char_indices().peekable();
    let mut bi = b.char_indices().peekable();
    let mut leading_zero_tie = Ordering::Equal;

    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => {
                return leading_zero_tie.then_with(|| a.cmp(b));
            }
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some((apos, ac)), Some((bpos, bc)))
                if ac.is_ascii_digit() && bc.is_ascii_digit() =>
            {
                let a_end = consume_ascii_digits(a, &mut ai);
                let b_end = consume_ascii_digits(b, &mut bi);
                let a_num = &a[apos..a_end];
                let b_num = &b[bpos..b_end];

                let a_trim = a_num.trim_start_matches('0');
                let b_trim = b_num.trim_start_matches('0');

                let ord = a_trim.len().cmp(&b_trim.len()).then_with(|| a_trim.cmp(b_trim));
                if ord != Ordering::Equal {
                    return ord;
                }
                if leading_zero_tie == Ordering::Equal {
                    leading_zero_tie = a_num.len().cmp(&b_num.len());
                }
            }
            (Some((_, ac)), Some((_, bc))) => {
                ai.next();
                bi.next();
                let ord = ac.to_lowercase().cmp(bc.to_lowercase());
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

fn consume_ascii_digits(
    s: &str,
    iter: &mut std::iter::Peekable<std::str::CharIndices<'_>>,
) -> usize {
    let mut end = s.len();
    while let Some(&(idx, ch)) = iter.peek() {
        if ch.is_ascii_digit() {
            iter.next();
            end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    end
}

fn file_name_str(path: &Path) -> &str {
    path.file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
}

fn by_name(a: &PathBuf, b: &PathBuf) -> Ordering {
    natural_cmp_ci(file_name_str(a), file_name_str(b)).then_with(|| a.as_os_str().cmp(b.as_os_str()))
}

fn file_stem_lower(path: &Path) -> String {
    path.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// Sound formats that come with films, hardly ever as songs.
fn is_film_sound(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| ["mka", "ac3", "eac3", "dts"].iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// Media kind of a folder playlist: video files and music files never mix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaylistKind {
    #[default]
    Video,
    Music,
}

impl PlaylistKind {
    pub fn for_path(path: &Path) -> Self {
        if is_audio_path(path) {
            Self::Music
        } else {
            Self::Video
        }
    }

    pub fn matches(self, path: &Path) -> bool {
        match self {
            Self::Video => is_video_path(path),
            Self::Music => is_audio_path(path),
        }
    }

    pub fn is_music(self) -> bool {
        self == Self::Music
    }
}

/// Ordered list of playable files (either videos or songs) in the active folder.
#[derive(Debug, Clone, Default)]
pub struct FolderPlaylist {
    items: Vec<PathBuf>,
    current_index: Option<usize>,
    /// True once built from a real folder scan (false for a single-file placeholder before scan).
    scanned: bool,
    kind: PlaylistKind,
}

impl FolderPlaylist {
    /// Scan playable siblings of `opened_file` from disk (only videos for video, only audio for music).
    pub fn scan_folder_entries(opened_file: &Path) -> Vec<PathBuf> {
        let kind = PlaylistKind::for_path(opened_file);
        let mut entries = Vec::new();
        let mut films = Vec::new();
        if let Some(parent) = opened_file.parent() {
            if let Ok(rd) = fs::read_dir(parent) {
                for entry in rd.flatten() {
                    let path = entry.path();
                    if kind.matches(&path)
                        && entry.file_type().map(|ft| ft.is_file()).unwrap_or(false)
                    {
                        entries.push(path);
                    } else if kind.is_music() && is_video_path(&path) {
                        films.push(file_stem_lower(&path));
                    }
                }
            }
        }
        // `Film.fa.mka` beside `Film.mkv` is a sound track, not a song of the folder.
        if !films.is_empty() {
            entries.retain(|p| p == opened_file || !is_film_sound(p) || !films.iter().any(|f| file_stem_lower(p).starts_with(f.as_str())));
        }
        entries
    }

    /// Build a folder playlist from disk by scanning siblings of `opened_file`.
    /// Intended to be invoked on a background worker thread so startup never blocks.
    pub fn from_folder_scan(opened_file: &Path) -> Self {
        Self::from_entries(Self::scan_folder_entries(opened_file), opened_file)
    }

    /// Single-file placeholder used while waiting for the first folder scan of a new directory.
    pub fn from_placeholder(current: PathBuf) -> Self {
        let kind = PlaylistKind::for_path(&current);
        Self {
            items: vec![current],
            current_index: Some(0),
            scanned: false,
            kind,
        }
    }

    /// Pure constructor for tests or pre-scanned folder entries.
    pub fn from_entries(entries: Vec<PathBuf>, current: &Path) -> Self {
        let kind = PlaylistKind::for_path(current);
        let items = normalize_and_sort_entries(entries, current);
        let target_key = normalize_path_key(current);
        let current_index = items
            .iter()
            .position(|p| normalize_path_key(p) == target_key);

        Self {
            items,
            current_index,
            scanned: true,
            kind,
        }
    }

    pub fn kind(&self) -> PlaylistKind {
        self.kind
    }

    pub fn is_music(&self) -> bool {
        self.kind.is_music()
    }

    pub fn is_scanned(&self) -> bool {
        self.scanned
    }

    pub fn folder(&self) -> Option<&Path> {
        self.current()
            .or_else(|| self.items.first().map(PathBuf::as_path))
            .and_then(|p| p.parent())
    }

    pub fn same_folder(&self, path: &Path) -> bool {
        if self.kind != PlaylistKind::for_path(path) {
            return false;
        }
        let Some(cur_dir) = self.folder() else {
            return false;
        };
        let Some(other_dir) = path.parent() else {
            return false;
        };
        normalize_path_key(cur_dir) == normalize_path_key(other_dir)
    }

    pub fn file_names(&self) -> Vec<String> {
        self.items
            .iter()
            .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_string))
            .collect()
    }

    /// Move entry at `from` so its index after the move is `to`. Keeps `current_index` on the same item.
    pub fn move_item(&mut self, from: usize, to: usize) -> bool {
        if from >= self.items.len() || to >= self.items.len() || from == to {
            return false;
        }
        let item = self.items.remove(from);
        self.items.insert(to, item);
        if let Some(cur) = self.current_index {
            self.current_index = Some(if cur == from {
                to
            } else if from < to && cur > from && cur <= to {
                cur - 1
            } else if to < from && cur >= to && cur < from {
                cur + 1
            } else {
                cur
            });
        }
        true
    }

    /// True when the order differs from the one by name.
    pub fn is_moved(&self) -> bool {
        self.items.windows(2).any(|w| by_name(&w[0], &w[1]).is_gt())
    }

    /// Restore natural filename sort order while keeping `current_index` on the same item.
    pub fn sort_natural(&mut self) {
        let cur_key = self.current().map(normalize_path_key);
        self.items.sort_by(|a, b| by_name(a, b));
        if let Some(key) = cur_key {
            self.current_index = self
                .items
                .iter()
                .position(|p| normalize_path_key(p) == key);
        }
    }

    /// Merge a fresh disk scan into this playlist.
    /// - Same scanned folder: keep current order, drop deleted files, append new files in natural order.
    /// - New folder (or initial placeholder): apply `saved_order` if present, else natural order.
    pub fn merge_scan(
        &mut self,
        scanned: Vec<PathBuf>,
        current: &Path,
        saved_order: Option<&[String]>,
    ) {
        let kind = PlaylistKind::for_path(current);
        let natural = normalize_and_sort_entries(scanned, current);
        let merged = if self.scanned && self.same_folder(current) {
            merge_keeping_existing(&self.items, natural)
        } else if let Some(order_names) = saved_order {
            apply_saved_name_order(order_names, natural)
        } else {
            natural
        };

        let target_key = normalize_path_key(current);
        self.current_index = merged
            .iter()
            .position(|p| normalize_path_key(p) == target_key);
        self.items = merged;
        self.kind = kind;
        self.scanned = true;
    }

    pub fn items(&self) -> &[PathBuf] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn current_index(&self) -> Option<usize> {
        self.current_index
    }

    pub fn current(&self) -> Option<&Path> {
        self.current_index
            .and_then(|i| self.items.get(i))
            .map(PathBuf::as_path)
    }

    pub fn has_prev(&self) -> bool {
        self.current_index.map(|i| i > 0).unwrap_or(false)
    }

    pub fn has_next(&self) -> bool {
        self.current_index
            .map(|i| i + 1 < self.items.len())
            .unwrap_or(false)
    }

    pub fn prev_path(&self) -> Option<&Path> {
        let idx = self.current_index?;
        if idx == 0 {
            None
        } else {
            self.items.get(idx - 1).map(PathBuf::as_path)
        }
    }

    pub fn next_path(&self) -> Option<&Path> {
        let idx = self.current_index?;
        self.items.get(idx + 1).map(PathBuf::as_path)
    }

    pub fn get(&self, index: usize) -> Option<&Path> {
        self.items.get(index).map(PathBuf::as_path)
    }

    pub fn set_current(&mut self, path: &Path) -> bool {
        let key = normalize_path_key(path);
        if let Some(idx) = self.items.iter().position(|p| normalize_path_key(p) == key) {
            self.current_index = Some(idx);
            true
        } else {
            false
        }
    }
}

fn normalize_and_sort_entries(mut entries: Vec<PathBuf>, current: &Path) -> Vec<PathBuf> {
    let target_key = normalize_path_key(current);
    let has_current = entries.iter().any(|p| normalize_path_key(p) == target_key);
    if !has_current {
        entries.push(current.to_path_buf());
    }
    entries.sort_by(|a, b| {
        natural_cmp_ci(file_name_str(a), file_name_str(b))
            .then_with(|| a.as_os_str().cmp(b.as_os_str()))
    });
    entries.dedup_by(|a, b| normalize_path_key(a) == normalize_path_key(b));
    entries
}

fn merge_keeping_existing(existing: &[PathBuf], natural: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut by_key: Vec<(String, Option<PathBuf>)> = natural
        .into_iter()
        .map(|p| (normalize_path_key(&p), Some(p)))
        .collect();

    let mut out = Vec::with_capacity(by_key.len());
    for old in existing {
        let key = normalize_path_key(old);
        if let Some(slot) = by_key.iter_mut().find(|(k, p)| p.is_some() && *k == key) {
            if let Some(p) = slot.1.take() {
                out.push(p);
            }
        }
    }
    for (_, rem) in by_key {
        if let Some(p) = rem {
            out.push(p);
        }
    }
    out
}

fn apply_saved_name_order(saved_names: &[String], natural: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut slots: Vec<(String, Option<PathBuf>)> = natural
        .into_iter()
        .map(|p| (file_name_str(&p).to_lowercase(), Some(p)))
        .collect();

    let mut out = Vec::with_capacity(slots.len());
    let mut seen = HashSet::new();
    for name in saved_names {
        let lower = name.to_lowercase();
        if !seen.insert(lower.clone()) {
            continue;
        }
        if let Some(slot) = slots.iter_mut().find(|(n, p)| p.is_some() && *n == lower) {
            if let Some(p) = slot.1.take() {
                out.push(p);
            }
        }
    }
    for (_, rem) in slots {
        if let Some(p) = rem {
            out.push(p);
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderOrderEntry {
    pub folder_key: String,
    /// Separate saved order for music vs video in the same folder; old files default to `false` (video).
    #[serde(default)]
    pub music: bool,
    pub files: Vec<String>,
    #[serde(default)]
    pub updated_at: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct PlaylistOrderFile {
    version: u32,
    folders: Vec<FolderOrderEntry>,
}

/// Persists custom per-folder playlist order (file names only, newest 50 folders).
#[derive(Debug, Clone)]
pub struct PlaylistOrderStore {
    path: PathBuf,
    entries: Vec<FolderOrderEntry>,
}

impl PlaylistOrderStore {
    pub fn load_from_dir(dir: &Path) -> Self {
        Self::load_from_path(dir.join(PLAYLIST_ORDER_FILE_NAME))
    }

    pub fn load_from_path(path: PathBuf) -> Self {
        let mut entries = crate::core::shared::read(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<PlaylistOrderFile>(&text).ok())
            .map(|f| f.folders)
            .unwrap_or_default();
        entries.retain(|e| !e.folder_key.is_empty() && !e.files.is_empty());
        trim_orders(&mut entries, PLAYLIST_ORDER_MAX_FOLDERS);
        Self { path, entries }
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

    pub fn get_order(&self, folder: &Path) -> Option<&[String]> {
        self.get_order_for(folder, false)
    }

    pub fn get_order_for(&self, folder: &Path, music: bool) -> Option<&[String]> {
        let key = normalize_path_key(folder);
        self.entries
            .iter()
            .find(|e| e.folder_key == key && e.music == music)
            .map(|e| e.files.as_slice())
    }

    pub fn save_order(&mut self, folder: &Path, files: Vec<String>) -> io::Result<()> {
        self.save_order_for_at(folder, false, files, unix_now_secs())
    }

    pub fn save_order_for(
        &mut self,
        folder: &Path,
        music: bool,
        files: Vec<String>,
    ) -> io::Result<()> {
        self.save_order_for_at(folder, music, files, unix_now_secs())
    }

    pub fn save_order_at(
        &mut self,
        folder: &Path,
        files: Vec<String>,
        now: u64,
    ) -> io::Result<()> {
        self.save_order_for_at(folder, false, files, now)
    }

    pub fn save_order_for_at(
        &mut self,
        folder: &Path,
        music: bool,
        files: Vec<String>,
        now: u64,
    ) -> io::Result<()> {
        let key = normalize_path_key(folder);
        if key.is_empty() || files.is_empty() {
            return Ok(());
        }
        self.entries
            .retain(|e| !(e.folder_key == key && e.music == music));
        self.entries.push(FolderOrderEntry {
            folder_key: key,
            music,
            files,
            updated_at: now,
        });
        trim_orders(&mut self.entries, PLAYLIST_ORDER_MAX_FOLDERS);
        self.write_disk()
    }

    pub fn forget_folder(&mut self, folder: &Path) -> io::Result<bool> {
        self.forget_folder_for(folder, false)
    }

    pub fn forget_folder_for(&mut self, folder: &Path, music: bool) -> io::Result<bool> {
        let key = normalize_path_key(folder);
        let before = self.entries.len();
        self.entries
            .retain(|e| !(e.folder_key == key && e.music == music));
        if self.entries.len() != before {
            self.write_disk()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub fn set_order_in_memory(&mut self, folder: &Path, files: Vec<String>) -> Option<Vec<u8>> {
        self.set_order_for_in_memory(folder, false, files)
    }

    pub fn set_order_for_in_memory(
        &mut self,
        folder: &Path,
        music: bool,
        files: Vec<String>,
    ) -> Option<Vec<u8>> {
        let key = normalize_path_key(folder);
        if key.is_empty() || files.is_empty() {
            return None;
        }
        self.entries
            .retain(|e| !(e.folder_key == key && e.music == music));
        self.entries.push(FolderOrderEntry {
            folder_key: key,
            music,
            files,
            updated_at: unix_now_secs(),
        });
        trim_orders(&mut self.entries, PLAYLIST_ORDER_MAX_FOLDERS);
        self.serialize_bytes().ok()
    }

    pub fn forget_folder_in_memory(&mut self, folder: &Path) -> Option<Vec<u8>> {
        self.forget_folder_for_in_memory(folder, false)
    }

    pub fn forget_folder_for_in_memory(&mut self, folder: &Path, music: bool) -> Option<Vec<u8>> {
        let key = normalize_path_key(folder);
        let before = self.entries.len();
        self.entries
            .retain(|e| !(e.folder_key == key && e.music == music));
        if self.entries.len() != before {
            self.serialize_bytes().ok()
        } else {
            None
        }
    }

    pub fn serialize_bytes(&self) -> io::Result<Vec<u8>> {
        let file = PlaylistOrderFile {
            version: PLAYLIST_ORDER_VERSION,
            folders: self.entries.clone(),
        };
        serde_json::to_vec_pretty(&file)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    fn write_disk(&self) -> io::Result<()> {
        let json = self.serialize_bytes()?;
        write_atomic(&self.path, &json)
    }
}

fn trim_orders(entries: &mut Vec<FolderOrderEntry>, max: usize) {
    if entries.len() <= max {
        return;
    }
    let mut indexed: Vec<(usize, FolderOrderEntry)> = entries.drain(..).enumerate().collect();
    indexed.sort_by(|(ia, a), (ib, b)| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| ib.cmp(ia))
    });
    indexed.truncate(max);
    entries.extend(indexed.into_iter().map(|(_, e)| e));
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
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn make_temp_dir(label: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "rvp_playlist_test_{}_{}_{}",
            label,
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn natural_sort_handles_numbers_case_and_unicode() {
        let mut names = vec![
            "ep10.mkv",
            "EP2.mkv",
            "ep1.mkv",
            "ep20.mkv",
            "ep3.mkv",
            "ep02.mkv",
        ];
        names.sort_by(|a, b| natural_cmp_ci(a, b));
        assert_eq!(
            names,
            vec!["ep1.mkv", "EP2.mkv", "ep02.mkv", "ep3.mkv", "ep10.mkv", "ep20.mkv"]
        );

        assert_eq!(natural_cmp_ci("قسمت 2.mkv", "قسمت 10.mkv"), Ordering::Less);
        assert_eq!(
            natural_cmp_ci("id9999999999999999999999999.mp4", "id2.mp4"),
            Ordering::Greater
        );
    }

    #[test]
    fn folder_scan_filters_videos_and_navigates() {
        let dir = make_temp_dir("scan");
        for name in ["ep10.mp4", "ep2.mkv", "ep1.webm", "notes.txt", "ep2.fa.srt"] {
            fs::write(dir.join(name), b"").unwrap();
        }
        fs::create_dir_all(dir.join("Subs")).unwrap();

        let pl = FolderPlaylist::from_folder_scan(&dir.join("ep2.mkv"));
        assert_eq!(pl.len(), 3);
        assert_eq!(pl.current_index(), Some(1));
        assert!(pl.has_prev());
        assert!(pl.has_next());
        assert_eq!(
            pl.prev_path().unwrap().file_name().unwrap(),
            "ep1.webm"
        );
        assert_eq!(
            pl.next_path().unwrap().file_name().unwrap(),
            "ep10.mp4"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn move_item_updates_order_and_tracks_current_index() {
        let dir = Path::new(r"C:\Videos");
        let files = vec![
            dir.join("a.mp4"),
            dir.join("b.mp4"),
            dir.join("c.mp4"),
            dir.join("d.mp4"),
        ];
        let mut pl = FolderPlaylist::from_entries(files, &dir.join("b.mp4"));
        assert_eq!(pl.current_index(), Some(1));

        // Move current item forward: [a, c, d, b], current=3
        assert!(pl.move_item(1, 3));
        assert_eq!(pl.file_names(), vec!["a.mp4", "c.mp4", "d.mp4", "b.mp4"]);
        assert_eq!(pl.current_index(), Some(3));
        assert_eq!(pl.current().unwrap().file_name().unwrap(), "b.mp4");

        // Move another item backward across current: move d(2) to 0 -> [d, a, c, b], current stays 3
        assert!(pl.move_item(2, 0));
        assert_eq!(pl.file_names(), vec!["d.mp4", "a.mp4", "c.mp4", "b.mp4"]);
        assert_eq!(pl.current_index(), Some(3));

        // Move current backward: move b(3) to 1 -> [d, b, a, c], current=1
        assert!(pl.move_item(3, 1));
        assert_eq!(pl.file_names(), vec!["d.mp4", "b.mp4", "a.mp4", "c.mp4"]);
        assert_eq!(pl.current_index(), Some(1));
        assert_eq!(pl.prev_path().unwrap().file_name().unwrap(), "d.mp4");
        assert_eq!(pl.next_path().unwrap().file_name().unwrap(), "a.mp4");

        // Move item forward across current: move d(0) to 2 -> [b, a, d, c], current=0
        assert!(pl.move_item(0, 2));
        assert_eq!(pl.file_names(), vec!["b.mp4", "a.mp4", "d.mp4", "c.mp4"]);
        assert_eq!(pl.current_index(), Some(0));

        // No-op / out of bounds
        assert!(!pl.move_item(1, 1));
        assert!(!pl.move_item(0, 99));

        // Sort natural restores order and keeps current on b.mp4
        pl.sort_natural();
        assert_eq!(pl.file_names(), vec!["a.mp4", "b.mp4", "c.mp4", "d.mp4"]);
        assert_eq!(pl.current_index(), Some(1));
    }

    #[test]
    fn merge_scan_preserves_custom_order_drops_missing_appends_new() {
        let dir = Path::new(r"C:\Series");
        let mut pl = FolderPlaylist::from_entries(
            vec![dir.join("ep1.mp4"), dir.join("ep2.mp4"), dir.join("ep3.mp4")],
            &dir.join("ep1.mp4"),
        );
        // Reorder to [ep3, ep1, ep2]
        assert!(pl.move_item(2, 0));
        assert_eq!(pl.file_names(), vec!["ep3.mp4", "ep1.mp4", "ep2.mp4"]);

        // Now ep2 was deleted, ep10 and ep4 were added; user opened ep3
        pl.merge_scan(
            vec![
                dir.join("ep10.mp4"),
                dir.join("ep1.mp4"),
                dir.join("ep3.mp4"),
                dir.join("ep4.mp4"),
            ],
            &dir.join("ep3.mp4"),
            None,
        );
        assert_eq!(
            pl.file_names(),
            vec!["ep3.mp4", "ep1.mp4", "ep4.mp4", "ep10.mp4"]
        );
        assert_eq!(pl.current_index(), Some(0));
    }

    #[test]
    fn merge_scan_from_placeholder_applies_saved_order_or_natural() {
        let dir = Path::new(r"C:\Movies");
        let scanned = vec![dir.join("ep1.mp4"), dir.join("ep2.mp4"), dir.join("ep3.mp4")];

        // Without saved order: natural order (current stays at index 1, not 0)
        let mut pl = FolderPlaylist::from_placeholder(dir.join("ep2.mp4"));
        pl.merge_scan(scanned.clone(), &dir.join("ep2.mp4"), None);
        assert_eq!(pl.file_names(), vec!["ep1.mp4", "ep2.mp4", "ep3.mp4"]);
        assert_eq!(pl.current_index(), Some(1));

        // With saved order (includes deleted file ep99, omits new file ep1)
        let mut pl2 = FolderPlaylist::from_placeholder(dir.join("ep2.mp4"));
        let saved = vec!["ep3.mp4".into(), "ep99.mp4".into(), "ep2.mp4".into()];
        pl2.merge_scan(scanned, &dir.join("ep2.mp4"), Some(&saved));
        assert_eq!(pl2.file_names(), vec!["ep3.mp4", "ep2.mp4", "ep1.mp4"]);
        assert_eq!(pl2.current_index(), Some(1));
    }

    #[test]
    fn order_store_persists_caps_at_50_and_forgets() {
        let dir = make_temp_dir("order_store");
        let mut store = PlaylistOrderStore::load_from_dir(&dir);
        assert!(!store.path().exists());

        for i in 0..55u64 {
            let folder = dir.join(format!("f{i}"));
            store
                .save_order_at(&folder, vec![format!("v{i}.mp4")], 1000 + i)
                .unwrap();
        }
        assert!(store.path().exists());
        assert_eq!(store.len(), PLAYLIST_ORDER_MAX_FOLDERS);

        let reloaded = PlaylistOrderStore::load_from_dir(&dir);
        assert_eq!(reloaded.len(), PLAYLIST_ORDER_MAX_FOLDERS);
        // Oldest 5 folders (0..5) evicted, newest kept
        assert!(reloaded.get_order(&dir.join("f0")).is_none());
        assert!(reloaded.get_order(&dir.join("f4")).is_none());
        assert_eq!(
            reloaded.get_order(&dir.join("f54")),
            Some(&["v54.mp4".to_string()][..])
        );

        let mut store2 = reloaded;
        assert!(store2.forget_folder(&dir.join("f54")).unwrap());
        assert!(!store2.forget_folder(&dir.join("f54")).unwrap());
        let reloaded2 = PlaylistOrderStore::load_from_dir(&dir);
        assert!(reloaded2.get_order(&dir.join("f54")).is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn songs_and_films_of_a_folder_stay_apart() {
        let dir = std::env::temp_dir().join(format!("rvp-mixed-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for n in ["Film.mkv", "Film.fa.mka", "Other.mka", "Clip.mp4", "Clip.mp3", "b.mp3"] {
            fs::write(dir.join(n), b"x").unwrap();
        }
        let names = |open: &str| {
            let mut v: Vec<_> = FolderPlaylist::scan_folder_entries(&dir.join(open)).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
            v.sort();
            v
        };
        let mut list = FolderPlaylist::from_folder_scan(&dir.join("b.mp3"));
        assert!(!list.is_moved() && list.move_item(0, 2) && list.is_moved());
        list.sort_natural();
        assert!(!list.is_moved());
        assert_eq!(names("b.mp3"), ["Clip.mp3", "Other.mka", "b.mp3"]);
        assert_eq!(names("Film.mkv"), ["Clip.mp4", "Film.mkv"]);
        assert_eq!(names("Film.fa.mka").len(), 4);
        let mut store = PlaylistOrderStore::load_from_dir(&dir);
        store.save_order_for(&dir, true, vec!["b.mp3".into()]).unwrap();
        store.save_order_for(&dir, false, vec!["Film.mkv".into()]).unwrap();
        assert_eq!(store.get_order_for(&dir, true).unwrap(), ["b.mp3"]);
        assert_eq!(store.get_order_for(&dir, false).unwrap(), ["Film.mkv"]);
        let _ = fs::remove_dir_all(&dir);
    }
}
