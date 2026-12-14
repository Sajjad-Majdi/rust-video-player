use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::core::music::PlayMode;
use crate::core::paths::normalize_path_key;

const MAX_HISTORY: usize = 500;
static SEED_SEQ: AtomicU64 = AtomicU64::new(1);

/// Pure music play-order state machine supporting RepeatAll, RepeatOne and Shuffle.
///
/// Tracks items by normalized path key so background folder scans and playlist reorders
/// never corrupt shuffle history or upcoming order.
#[derive(Debug, Clone)]
pub struct MusicPlayOrder {
    mode: PlayMode,
    folder_key: Option<String>,
    history: Vec<String>,
    hist_pos: usize,
    upcoming: VecDeque<String>,
    known: HashSet<String>,
    failed: HashSet<String>,
    rng: u64,
}

impl Default for MusicPlayOrder {
    fn default() -> Self {
        Self::new(PlayMode::default())
    }
}

impl MusicPlayOrder {
    pub fn new(mode: PlayMode) -> Self {
        Self::with_seed(mode, make_seed())
    }

    pub fn with_seed(mode: PlayMode, seed: u64) -> Self {
        Self {
            mode,
            folder_key: None,
            history: Vec::new(),
            hist_pos: 0,
            upcoming: VecDeque::new(),
            known: HashSet::new(),
            failed: HashSet::new(),
            rng: if seed == 0 { 0x9E37_79B9_7F4A_7C15 } else { seed },
        }
    }

    pub fn mode(&self) -> PlayMode {
        self.mode
    }

    /// Clear all folder/shuffle/error tracking (e.g. when closing media or switching to video).
    pub fn reset(&mut self) {
        self.folder_key = None;
        self.history.clear();
        self.hist_pos = 0;
        self.upcoming.clear();
        self.known.clear();
        self.failed.clear();
    }

    /// Clear broken-file tracking once any song successfully loads.
    pub fn mark_loaded(&mut self) {
        self.failed.clear();
    }

    /// Change the active play mode and keep shuffle state consistent with `items` / `current`.
    pub fn set_mode(&mut self, mode: PlayMode, items: &[PathBuf], current: Option<usize>) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        if mode == PlayMode::Shuffle {
            self.rebuild_shuffle(items, current);
        }
    }

    /// Synchronize with the current folder playlist (called on open, scan completion, reorder, sort).
    pub fn sync_playlist(&mut self, items: &[PathBuf], current: Option<usize>) {
        let new_folder = folder_key_for(items, current);
        if new_folder != self.folder_key {
            self.folder_key = new_folder;
            self.failed.clear();
            self.rebuild_shuffle(items, current);
            return;
        }

        let keys: Vec<String> = items.iter().map(|p| normalize_path_key(p)).collect();
        let key_set: HashSet<&str> = keys.iter().map(String::as_str).collect();
        let cur_key = current.and_then(|i| keys.get(i)).cloned();

        // Drop deleted files from upcoming and history.
        self.upcoming.retain(|k| key_set.contains(k.as_str()));
        if !self.history.is_empty() {
            let mut new_hist = Vec::with_capacity(self.history.len());
            let mut new_pos = 0usize;
            for (idx, k) in self.history.drain(..).enumerate() {
                if key_set.contains(k.as_str()) {
                    if idx <= self.hist_pos {
                        new_pos = new_hist.len();
                    }
                    new_hist.push(k);
                }
            }
            self.history = new_hist;
            self.hist_pos = new_pos.min(self.history.len().saturating_sub(1));
        }

        if let Some(ref cur) = cur_key {
            if self.history.is_empty() {
                self.history.push(cur.clone());
                self.hist_pos = 0;
            } else if self.history.get(self.hist_pos) != Some(cur) {
                if let Some(pos) = self.history.iter().rposition(|k| k == cur) {
                    self.hist_pos = pos;
                } else {
                    self.history.push(cur.clone());
                    self.hist_pos = self.history.len() - 1;
                }
            }
        }

        // Insert newly discovered songs (e.g. when the initial background folder scan arrives).
        let mut added: Vec<String> = keys
            .iter()
            .filter(|k| {
                !self.known.contains(k.as_str())
                    && cur_key.as_deref() != Some(k.as_str())
                    && !self.upcoming.iter().any(|u| u == *k)
            })
            .cloned()
            .collect();
        if !added.is_empty() {
            self.shuffle_slice(&mut added);
            for k in added {
                self.upcoming.push_back(k);
            }
        }

        self.known = keys.iter().cloned().collect();
        if keys.len() >= 2 && self.upcoming.is_empty() {
            self.refill_upcoming(&keys, cur_key.as_deref());
        }
    }

    /// Record a song chosen manually by the user within the same folder.
    /// Keeps the rest of the shuffle order intact while removing the picked song from `upcoming`.
    pub fn on_manual_pick(&mut self, items: &[PathBuf], picked_index: usize) {
        let new_folder = folder_key_for(items, Some(picked_index));
        if new_folder != self.folder_key {
            self.folder_key = new_folder;
            self.failed.clear();
            self.rebuild_shuffle(items, Some(picked_index));
            return;
        }
        let Some(picked_path) = items.get(picked_index) else {
            return;
        };
        let picked_key = normalize_path_key(picked_path);
        let keys: Vec<String> = items.iter().map(|p| normalize_path_key(p)).collect();

        // Keep history as what was really played; branch forward if user was back in history.
        if self.history.is_empty() {
            self.history.push(picked_key.clone());
            self.hist_pos = 0;
        } else {
            if self.hist_pos + 1 < self.history.len() {
                self.history.truncate(self.hist_pos + 1);
            }
            if self.history.last().map(String::as_str) != Some(picked_key.as_str()) {
                self.history.push(picked_key.clone());
                self.trim_history();
            }
            self.hist_pos = self.history.len() - 1;
        }

        // Remove the picked song from the remaining cycle so it doesn't repeat right away,
        // preserving the relative order of all other upcoming songs.
        self.upcoming.retain(|k| k != &picked_key);
        if keys.len() >= 2 && self.upcoming.is_empty() {
            self.refill_upcoming(&keys, Some(&picked_key));
        }
    }

    /// Index that the Next button will jump to (also used for `has_next` and `next_title_cache`).
    pub fn peek_next(&self, items: &[PathBuf], current: Option<usize>) -> Option<usize> {
        let n = items.len();
        let cur = current?;
        if n < 2 || cur >= n {
            return None;
        }
        match self.mode {
            PlayMode::RepeatAll | PlayMode::RepeatOne => Some((cur + 1) % n),
            PlayMode::Shuffle => {
                if self.hist_pos + 1 < self.history.len() {
                    let key = &self.history[self.hist_pos + 1];
                    return find_key_index(items, key);
                }
                if let Some(key) = self.upcoming.front() {
                    return find_key_index(items, key);
                }
                Some((cur + 1) % n)
            }
        }
    }

    /// Index that the Prev button will jump to (also used for `has_prev` and `prev_title_cache`).
    pub fn peek_prev(&self, items: &[PathBuf], current: Option<usize>) -> Option<usize> {
        let n = items.len();
        let cur = current?;
        if n < 2 || cur >= n {
            return None;
        }
        match self.mode {
            PlayMode::RepeatAll | PlayMode::RepeatOne => Some((cur + n - 1) % n),
            PlayMode::Shuffle => {
                if self.hist_pos > 0 {
                    let key = &self.history[self.hist_pos - 1];
                    find_key_index(items, key)
                } else {
                    // Nothing was played before it: from its own start again.
                    Some(cur)
                }
            }
        }
    }

    /// Advance one track for the Next button (agrees with `peek_next`).
    pub fn step_next(&mut self, items: &[PathBuf], current: Option<usize>) -> Option<usize> {
        let n = items.len();
        let cur = current?;
        if n < 2 || cur >= n {
            return None;
        }
        match self.mode {
            PlayMode::RepeatAll | PlayMode::RepeatOne => Some((cur + 1) % n),
            PlayMode::Shuffle => self.step_shuffle_forward(items, cur),
        }
    }

    /// Step backward one track for the Prev button (agrees with `peek_prev`).
    pub fn step_prev(&mut self, items: &[PathBuf], current: Option<usize>) -> Option<usize> {
        let n = items.len();
        let cur = current?;
        if n < 2 || cur >= n {
            return None;
        }
        match self.mode {
            PlayMode::RepeatAll | PlayMode::RepeatOne => Some((cur + n - 1) % n),
            PlayMode::Shuffle => {
                if self.hist_pos == 0 {
                    return Some(cur);
                }
                self.hist_pos -= 1;
                let key = &self.history[self.hist_pos];
                find_key_index(items, key)
            }
        }
    }

    /// Target index when the current song finishes naturally (EOF).
    /// A single-song folder repeats itself in every mode.
    pub fn step_eof(&mut self, items: &[PathBuf], current: Option<usize>) -> Option<usize> {
        let n = items.len();
        let cur = current?;
        if n == 0 || cur >= n {
            return None;
        }
        if n == 1 {
            return Some(0);
        }
        match self.mode {
            PlayMode::RepeatOne => Some(cur),
            PlayMode::RepeatAll => Some((cur + 1) % n),
            PlayMode::Shuffle => self.step_shuffle_forward(items, cur),
        }
    }

    /// Handle a song that failed to play: mark it broken and pick the next unbroken song.
    /// Returns `None` if every song in the folder has failed (stops with error, no endless loop).
    pub fn step_on_error(
        &mut self,
        items: &[PathBuf],
        current: Option<usize>,
        prefer_prev: bool,
    ) -> Option<usize> {
        let n = items.len();
        let cur = current?;
        if n == 0 || cur >= n {
            return None;
        }
        let cur_key = normalize_path_key(&items[cur]);
        self.failed.insert(cur_key.clone());

        if n <= 1 {
            return None;
        }

        let keys: Vec<String> = items.iter().map(|p| normalize_path_key(p)).collect();
        if keys.iter().all(|k| self.failed.contains(k)) {
            return None;
        }

        match self.mode {
            PlayMode::RepeatAll | PlayMode::RepeatOne => {
                // RepeatOne still skips forward on error so a broken file never loops itself.
                let go_back = prefer_prev && self.mode == PlayMode::RepeatAll;
                for step in 1..n {
                    let idx = if go_back {
                        (cur + n - step) % n
                    } else {
                        (cur + step) % n
                    };
                    if !self.failed.contains(&keys[idx]) {
                        return Some(idx);
                    }
                }
                None
            }
            PlayMode::Shuffle => {
                // Don't keep an unplayable song in shuffle history.
                if self.history.get(self.hist_pos).map(String::as_str) == Some(cur_key.as_str()) {
                    self.history.remove(self.hist_pos);
                    if self.hist_pos > 0 && self.hist_pos >= self.history.len() {
                        self.hist_pos = self.history.len() - 1;
                    }
                }
                self.upcoming.retain(|k| !self.failed.contains(k));

                if prefer_prev {
                    while self.hist_pos > 0 {
                        let key = &self.history[self.hist_pos];
                        if !self.failed.contains(key) {
                            if let Some(idx) = find_key_index(items, key) {
                                return Some(idx);
                            }
                        }
                        self.hist_pos -= 1;
                    }
                }

                // Walk forward through any remaining unbroken upcoming songs (refilling once if needed).
                for _ in 0..2 {
                    while let Some(next_key) = self.upcoming.pop_front() {
                        if self.failed.contains(&next_key) {
                            continue;
                        }
                        if let Some(idx) = find_key_index(items, &next_key) {
                            self.push_history_forward(next_key.clone());
                            if self.upcoming.is_empty() && n >= 2 {
                                self.refill_upcoming(&keys, Some(&next_key));
                            }
                            return Some(idx);
                        }
                    }
                    self.refill_upcoming(&keys, Some(&cur_key));
                }
                None
            }
        }
    }

    fn step_shuffle_forward(&mut self, items: &[PathBuf], cur: usize) -> Option<usize> {
        let keys: Vec<String> = items.iter().map(|p| normalize_path_key(p)).collect();

        // If the user walked back via Prev, replay forward through history first.
        while self.hist_pos + 1 < self.history.len() {
            self.hist_pos += 1;
            let key = self.history[self.hist_pos].clone();
            if let Some(idx) = find_key_index(items, &key) {
                return Some(idx);
            }
        }

        // Otherwise pop the next song in the current shuffle cycle.
        while let Some(next_key) = self.upcoming.pop_front() {
            if let Some(idx) = find_key_index(items, &next_key) {
                self.push_history_forward(next_key.clone());
                if self.upcoming.is_empty() && keys.len() >= 2 {
                    self.refill_upcoming(&keys, Some(&next_key));
                }
                return Some(idx);
            }
        }

        // Fallback if upcoming was somehow empty.
        let cur_key = keys.get(cur).map(String::as_str);
        self.refill_upcoming(&keys, cur_key);
        let next_key = self.upcoming.pop_front()?;
        let idx = find_key_index(items, &next_key)?;
        self.push_history_forward(next_key.clone());
        if self.upcoming.is_empty() && keys.len() >= 2 {
            self.refill_upcoming(&keys, Some(&next_key));
        }
        Some(idx)
    }

    fn push_history_forward(&mut self, key: String) {
        if self.history.is_empty() {
            self.history.push(key);
            self.hist_pos = 0;
            return;
        }
        if self.hist_pos + 1 < self.history.len() {
            self.history.truncate(self.hist_pos + 1);
        }
        if self.history.last().map(String::as_str) != Some(key.as_str()) {
            self.history.push(key);
            self.trim_history();
        }
        self.hist_pos = self.history.len() - 1;
    }

    fn trim_history(&mut self) {
        if self.history.len() > MAX_HISTORY {
            let excess = self.history.len() - MAX_HISTORY;
            self.history.drain(0..excess);
            self.hist_pos = self.hist_pos.saturating_sub(excess);
        }
    }

    fn rebuild_shuffle(&mut self, items: &[PathBuf], current: Option<usize>) {
        self.history.clear();
        self.hist_pos = 0;
        self.upcoming.clear();
        self.known.clear();

        let keys: Vec<String> = items.iter().map(|p| normalize_path_key(p)).collect();
        self.known = keys.iter().cloned().collect();

        let cur_key = current.and_then(|i| keys.get(i)).cloned();
        if let Some(ref cur) = cur_key {
            self.history.push(cur.clone());
            self.hist_pos = 0;
        }

        let mut rest: Vec<String> = keys
            .iter()
            .filter(|k| cur_key.as_deref() != Some(k.as_str()))
            .cloned()
            .collect();
        self.shuffle_slice(&mut rest);
        self.upcoming = VecDeque::from(rest);
    }

    /// Generate a fresh cycle containing every song once, never starting with `avoid_first`.
    fn refill_upcoming(&mut self, keys: &[String], avoid_first: Option<&str>) {
        if keys.len() < 2 {
            return;
        }
        let mut next_cycle = keys.to_vec();
        self.shuffle_slice(&mut next_cycle);
        if let Some(avoid) = avoid_first {
            if next_cycle.first().map(String::as_str) == Some(avoid) {
                let swap_idx = 1 + (self.next_u64() as usize % (next_cycle.len() - 1));
                next_cycle.swap(0, swap_idx);
            }
        }
        self.upcoming = VecDeque::from(next_cycle);
    }

    fn shuffle_slice<T>(&mut self, slice: &mut [T]) {
        for i in (1..slice.len()).rev() {
            let j = (self.next_u64() as usize) % (i + 1);
            slice.swap(i, j);
        }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

fn folder_key_for(items: &[PathBuf], current: Option<usize>) -> Option<String> {
    current
        .and_then(|i| items.get(i))
        .or_else(|| items.first())
        .and_then(|p| p.parent())
        .map(normalize_path_key)
}

fn find_key_index(items: &[PathBuf], key: &str) -> Option<usize> {
    items.iter().position(|p| normalize_path_key(p) == key)
}

fn make_seed() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0xA5A5_5A5A);
    let seq = SEED_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id() as u64;
    let mixed = nanos ^ (pid.rotate_left(17)) ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    if mixed == 0 {
        0xD1B5_4A32_D192_ED03
    } else {
        mixed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn songs(n: usize) -> Vec<PathBuf> {
        (0..n).map(|i| PathBuf::from(format!(r"C:\m\{i:02}.mp3"))).collect()
    }

    fn order(mode: PlayMode, items: &[PathBuf], cur: usize) -> MusicPlayOrder {
        let mut o = MusicPlayOrder::with_seed(mode, 7);
        o.sync_playlist(items, Some(cur));
        o
    }

    #[test]
    fn repeat_modes_wrap_and_one_song_stays() {
        let s = songs(3);
        let mut all = order(PlayMode::RepeatAll, &s, 2);
        assert_eq!((all.peek_next(&s, Some(2)), all.step_eof(&s, Some(2)), all.peek_prev(&s, Some(0))), (Some(0), Some(0), Some(2)));
        let mut one = order(PlayMode::RepeatOne, &s, 1);
        assert_eq!((one.step_eof(&s, Some(1)), one.step_next(&s, Some(1))), (Some(1), Some(2)));
        let single = songs(1);
        for m in [PlayMode::RepeatAll, PlayMode::RepeatOne, PlayMode::Shuffle] {
            let mut o = order(m, &single, 0);
            assert_eq!((o.step_eof(&single, Some(0)), o.peek_next(&single, Some(0)), o.peek_prev(&single, Some(0))), (Some(0), None, None));
        }
    }

    #[test]
    fn shuffle_plays_every_song_once_per_round_for_any_seed() {
        for seed in 1..60 {
            let s = songs(7);
            let mut o = MusicPlayOrder::with_seed(PlayMode::Shuffle, seed);
            o.sync_playlist(&s[3..4], Some(0));
            o.sync_playlist(&s, Some(3)); // the folder scan comes later
            let mut played = vec![3];
            for _ in 0..27 {
                let cur = *played.last().unwrap();
                let want = o.peek_next(&s, Some(cur));
                let got = o.step_eof(&s, Some(cur));
                assert_eq!(want, got);
                played.push(got.unwrap());
            }
            for round in played.chunks(7) {
                let mut r = round.to_vec();
                r.sort();
                assert_eq!(r, (0..7).collect::<Vec<_>>(), "seed {seed}: {played:?}");
            }
            assert!(played.windows(2).all(|w| w[0] != w[1]));
            let mut cur = played.pop().unwrap();
            while let Some(want) = played.pop() {
                cur = o.step_prev(&s, Some(cur)).unwrap();
                assert_eq!(cur, want);
            }
            assert_eq!(o.step_prev(&s, Some(cur)), Some(cur));
        }
    }

    #[test]
    fn a_picked_song_keeps_the_rest_of_the_round() {
        let s = songs(6);
        let mut o = order(PlayMode::Shuffle, &s, 0);
        let first = o.step_next(&s, Some(0)).unwrap();
        let pick = (1..6).find(|i| *i != first && Some(*i) != o.peek_next(&s, Some(first))).unwrap();
        let next = o.peek_next(&s, Some(first));
        o.on_manual_pick(&s, pick);
        assert_eq!(o.peek_next(&s, Some(pick)), next);
        assert_eq!(o.peek_prev(&s, Some(pick)), Some(first));
        let mut seen = vec![0, first, pick];
        for _ in 0..3 {
            seen.push(o.step_next(&s, seen.last().copied()).unwrap());
        }
        seen.sort();
        assert_eq!(seen, [0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn broken_songs_are_skipped_and_a_broken_folder_ends() {
        for m in [PlayMode::RepeatAll, PlayMode::RepeatOne, PlayMode::Shuffle] {
            let s = songs(5);
            let mut o = order(m, &s, 0);
            let (mut cur, mut tried) = (0, vec![0]);
            while let Some(n) = o.step_on_error(&s, Some(cur), false) {
                o.sync_playlist(&s, Some(n));
                assert!(!tried.contains(&n), "{m:?} {tried:?} {n}");
                tried.push(n);
                cur = n;
            }
            assert_eq!(tried.len(), 5, "{m:?}");
        }
    }

    #[test]
    fn deleted_songs_leave_the_order() {
        let s = songs(5);
        let mut o = order(PlayMode::Shuffle, &s, 0);
        let gone = o.peek_next(&s, Some(0)).unwrap();
        let left: Vec<PathBuf> = s.iter().enumerate().filter(|(i, _)| *i != gone).map(|(_, p)| p.clone()).collect();
        o.sync_playlist(&left, Some(0));
        let mut cur = 0;
        for _ in 0..10 {
            cur = o.step_next(&left, Some(cur)).unwrap();
            assert!(cur < 4);
        }
    }
}
