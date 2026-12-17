use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::core::command::clamp_volume;
use crate::core::music::PlayMode;
use crate::core::paths::{data_dir, write_atomic};
use crate::core::shared;

pub const SETTINGS_VERSION: u32 = 2;
pub const SETTINGS_FILE_NAME: &str = "settings.json";
pub const MIN_SUBTITLE_SIZE: u32 = 12;
pub const MAX_SUBTITLE_SIZE: u32 = 120;
pub const DEFAULT_SUBTITLE_SIZE: u32 = 42;
pub const MAX_SUBTITLE_DISTANCE: f32 = 20.0;
/// Whole picture with bars; window full, edges cut; window full, picture pulled; real size in the middle.
pub const VIDEO_FITS: [&str; 4] = ["fit", "fill", "stretch", "original"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub maximized: bool,
}

/// Persistent user settings (playback speed is intentionally per-session and not stored).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub version: u32,
    pub theme_id: String,
    pub volume: f64,
    pub muted: bool,
    pub remember_position: bool,
    pub hardware_decode: bool,
    pub auto_next: bool,
    pub subtitle_size: u32,
    /// Preferred font family name; empty means automatic Persian-capable fallback.
    pub subtitle_font: String,
    pub preferred_sub_langs: Vec<String>,
    pub preferred_audio_langs: Vec<String>,
    pub always_on_top: bool,
    pub last_open_folder: Option<String>,
    pub window_bounds: Option<WindowBounds>,
    /// Music opens in its own, smaller window.
    pub music_window_bounds: Option<WindowBounds>,
    /// Resize the window height to the video shape on open (normal windows only).
    pub fit_window_to_video: bool,
    /// One of `VIDEO_FITS`.
    pub video_fit: String,
    /// Fill letterbox/pillarbox bars in Fit mode with a soft blurred glow from the video's edges.
    pub ambient_bars: bool,
    /// Before 1.1 the look was only "outline" or "box"; read once, see `sanitize`.
    #[serde(skip_serializing)]
    pub subtitle_style: String,
    /// `#RRGGBB`.
    pub subtitle_color: String,
    /// `#RRGGBB`, or empty for no background.
    pub subtitle_back: String,
    /// Percent.
    pub subtitle_back_opacity: u32,
    /// Distance to the edge of the window in percent of its height, the same at the top and at the bottom.
    pub subtitle_distance: f32,
    /// Look for an online subtitle when a video has none in the subtitle languages, and offer it.
    pub suggest_online_subs: bool,
    /// What plays after a song.
    pub play_mode: PlayMode,
    /// One volume for all music (videos keep their own).
    pub music_volume: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            theme_id: "frost".to_string(),
            volume: 100.0,
            muted: false,
            remember_position: true,
            hardware_decode: true,
            auto_next: true,
            subtitle_size: DEFAULT_SUBTITLE_SIZE,
            subtitle_font: String::new(),
            preferred_sub_langs: vec!["fa".to_string()],
            preferred_audio_langs: Vec::new(),
            always_on_top: false,
            last_open_folder: None,
            window_bounds: None,
            music_window_bounds: None,
            fit_window_to_video: true,
            video_fit: VIDEO_FITS[0].to_string(),
            ambient_bars: true,
            subtitle_style: String::new(),
            subtitle_color: "#FFFFFF".to_string(),
            subtitle_back: String::new(),
            subtitle_back_opacity: 60,
            subtitle_distance: 4.0,
            suggest_online_subs: true,
            play_mode: PlayMode::default(),
            music_volume: 100.0,
        }
    }
}

impl Settings {
    /// Normalize any out-of-range values loaded from disk or UI input.
    pub fn sanitize(&mut self) {
        if self.version < SETTINGS_VERSION {
            // Pre-v2 stored the last playing video's volume globally; reset default app volume cleanly.
            self.volume = 100.0;
        }
        self.version = SETTINGS_VERSION;
        if self.theme_id.trim().is_empty() {
            self.theme_id = "frost".to_string();
        }
        self.volume = clamp_volume(self.volume);
        self.music_volume = clamp_volume(self.music_volume);
        self.subtitle_size = self
            .subtitle_size
            .clamp(MIN_SUBTITLE_SIZE, MAX_SUBTITLE_SIZE);
        if !VIDEO_FITS.contains(&self.video_fit.as_str()) {
            self.video_fit = VIDEO_FITS[0].to_string();
        }
        if std::mem::take(&mut self.subtitle_style) == "box" && self.subtitle_back.is_empty() {
            self.subtitle_back = "#000000".to_string();
        }
        if parse_color(&self.subtitle_color).is_none() {
            self.subtitle_color = "#FFFFFF".to_string();
        }
        if parse_color(&self.subtitle_back).is_none() {
            self.subtitle_back.clear();
        }
        self.subtitle_back_opacity = self.subtitle_back_opacity.clamp(10, 100);
        self.subtitle_distance = if self.subtitle_distance.is_finite() { self.subtitle_distance.clamp(0.0, MAX_SUBTITLE_DISTANCE) } else { 4.0 };
        for bounds in [&mut self.window_bounds, &mut self.music_window_bounds] {
            if bounds.is_some_and(|b| b.width < 320 || b.height < 200) {
                *bounds = None;
            }
        }
    }

    pub fn bounds(&self, music: bool) -> Option<WindowBounds> {
        if music { self.music_window_bounds } else { self.window_bounds }
    }

    pub fn set_bounds(&mut self, music: bool, bounds: WindowBounds) {
        *(if music { &mut self.music_window_bounds } else { &mut self.window_bounds }) = Some(bounds);
    }
}

/// `#RRGGBB` as a number.
pub fn parse_color(s: &str) -> Option<u32> {
    let h = s.strip_prefix('#').filter(|h| h.len() == 6 && h.is_ascii())?;
    u32::from_str_radix(h, 16).ok()
}

#[derive(Debug, Clone)]
pub struct SettingsStore {
    path: PathBuf,
    settings: Settings,
}

impl SettingsStore {
    pub fn load_default() -> Self {
        Self::load_from_dir(&data_dir())
    }

    pub fn load_from_dir(dir: &Path) -> Self {
        Self::load_from_path(dir.join(SETTINGS_FILE_NAME))
    }

    pub fn load_from_path(path: PathBuf) -> Self {
        let mut settings = fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<Settings>(&text).ok())
            .unwrap_or_default();
        if let Ok(text) = serde_json::to_string_pretty(&settings) {
            shared::set_known(&path, text);
        }
        settings.sanitize();
        Self { path, settings }
    }

    /// The other window saved settings: what it changed, except what belongs to this window (sound off, the picture
    /// size of the open film, the place of the window).
    pub fn changed_elsewhere(&mut self, music: bool) -> Option<Settings> {
        let mut next: Settings = serde_json::from_str(&fs::read_to_string(&self.path).ok()?).ok()?;
        next.sanitize();
        let mine = &self.settings;
        next.muted = mine.muted;
        next.video_fit = mine.video_fit.clone();
        next.last_open_folder = mine.last_open_folder.clone();
        if music {
            next.music_window_bounds = mine.music_window_bounds;
        } else {
            next.window_bounds = mine.window_bounds;
        }
        shared::set_known(&self.path, serde_json::to_string_pretty(&next).ok()?);
        (next != self.settings).then_some(next)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn get(&self) -> &Settings {
        &self.settings
    }

    pub fn get_mut(&mut self) -> &mut Settings {
        &mut self.settings
    }

    pub fn replace(&mut self, mut next: Settings) {
        next.sanitize();
        self.settings = next;
    }

    pub fn serialize_bytes(&mut self) -> io::Result<Vec<u8>> {
        self.settings.sanitize();
        serde_json::to_vec_pretty(&self.settings)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    pub fn save(&mut self) -> io::Result<()> {
        let json = self.serialize_bytes()?;
        write_atomic(&self.path, &json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn make_temp_dir(label: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "rvp_settings_test_{}_{}_{}",
            label,
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn old_box_look_becomes_a_background() {
        let mut s: Settings = serde_json::from_str(r#"{"subtitle_style": "box"}"#).unwrap();
        s.sanitize();
        assert_eq!((s.subtitle_back.as_str(), s.subtitle_back_opacity), ("#000000", 60));
        let mut t: Settings = serde_json::from_str(r#"{"subtitle_style": "outline", "subtitle_color": "red", "subtitle_distance": 99.0}"#).unwrap();
        t.sanitize();
        assert_eq!((t.subtitle_back.as_str(), t.subtitle_color.as_str(), t.subtitle_distance), ("", "#FFFFFF", 20.0));
        assert!(!serde_json::to_string(&s).unwrap().contains("subtitle_style"));
        assert_eq!(parse_color("#FF8000"), Some(0xFF8000));
        assert_eq!(parse_color("#F80"), None);
    }

    #[test]
    fn tolerates_unknown_and_missing_keys_and_ignores_speed() {
        let dir = make_temp_dir("tolerant");
        let path = dir.join(SETTINGS_FILE_NAME);
        fs::write(
            &path,
            r#"{
                "version": 99,
                "theme_id": "midnight",
                "volume": 250.0,
                "speed": 2.0,
                "future_flag": true
            }"#,
        )
        .unwrap();

        let mut store = SettingsStore::load_from_dir(&dir);
        let s = store.get();
        assert_eq!(s.version, SETTINGS_VERSION);
        assert_eq!(s.theme_id, "midnight");
        assert_eq!(s.volume, 200.0); // sanitized
        assert!(s.remember_position); // defaulted
        assert!(s.hardware_decode); // defaulted
        assert_eq!(s.subtitle_size, DEFAULT_SUBTITLE_SIZE);

        store.save().unwrap();
        let written = fs::read_to_string(&path).unwrap();
        assert!(!written.contains("\"speed\""));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_json_falls_back_to_defaults() {
        let dir = make_temp_dir("corrupt");
        fs::write(dir.join(SETTINGS_FILE_NAME), "{not valid json").unwrap();

        let store = SettingsStore::load_from_dir(&dir);
        assert_eq!(store.get(), &Settings::default());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_and_reload_round_trip() {
        let dir = make_temp_dir("roundtrip");
        let mut store = SettingsStore::load_from_dir(&dir);
        store.get_mut().theme_id = "sepia".into();
        store.get_mut().volume = 64.0;
        store.get_mut().muted = true;
        store.get_mut().subtitle_font = "Vazirmatn".into();
        store.get_mut().preferred_sub_langs = vec!["fa".into(), "en".into()];
        store.get_mut().preferred_audio_langs = vec!["en".into()];
        store.get_mut().always_on_top = true;
        store.get_mut().last_open_folder = Some(r"D:\Movies".into());
        store.get_mut().window_bounds = Some(WindowBounds {
            x: 100,
            y: 80,
            width: 1280,
            height: 720,
            maximized: false,
        });
        store.save().unwrap();

        let reloaded = SettingsStore::load_from_dir(&dir);
        assert_eq!(store.get(), reloaded.get());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn films_and_music_have_their_own_window() {
        let at = |width, height| WindowBounds { x: 10, y: 10, width, height, maximized: false };
        let mut s = Settings::default();
        s.set_bounds(false, at(1280, 720));
        s.set_bounds(true, at(480, 600));
        assert_eq!((s.bounds(false), s.bounds(true)), (Some(at(1280, 720)), Some(at(480, 600))));
        // Settings of 1.3 have no music window yet.
        let old: Settings = serde_json::from_str(r#"{"window_bounds":{"x":10,"y":10,"width":1280,"height":720}}"#).unwrap();
        assert_eq!((old.bounds(false), old.bounds(true)), (Some(at(1280, 720)), None));
    }

    #[test]
    fn two_windows_do_not_undo_each_others_settings() {
        let dir = make_temp_dir("two_windows");
        let (mut film, mut music) = (SettingsStore::load_from_dir(&dir), SettingsStore::load_from_dir(&dir));
        let path = film.path().to_path_buf();
        // Both live in one process here, so each turn restores what that process knew.
        let start = serde_json::to_string_pretty(film.get()).unwrap();
        film.get_mut().theme_id = "sage".into();
        film.get_mut().muted = true;
        shared::save(&path, &film.serialize_bytes().unwrap()).unwrap();
        shared::set_known(&path, start);
        music.get_mut().music_volume = 40.0;
        shared::save(&path, &music.serialize_bytes().unwrap()).unwrap();
        let both = SettingsStore::load_from_dir(&dir);
        assert_eq!((both.get().theme_id.as_str(), both.get().music_volume, both.get().muted), ("sage", 40.0, true));
        let next = music.changed_elsewhere(true).unwrap();
        assert_eq!((next.theme_id.as_str(), next.muted), ("sage", false), "sound off stays with its window");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn v1_settings_resets_legacy_global_volume_to_100() {
        let dir = make_temp_dir("v1_migrate");
        fs::write(
            dir.join(SETTINGS_FILE_NAME),
            r#"{"version": 1, "theme_id": "midnight", "volume": 145.0}"#,
        )
        .unwrap();
        let store = SettingsStore::load_from_dir(&dir);
        assert_eq!(store.get().version, SETTINGS_VERSION);
        assert_eq!(store.get().theme_id, "midnight");
        assert_eq!(store.get().volume, 100.0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_settings_file_defaults_auto_hide_options() {
        let dir = make_temp_dir("old_auto_hide");
        fs::write(
            dir.join(SETTINGS_FILE_NAME),
            r#"{"version": 2, "theme_id": "frost", "volume": 80.0}"#,
        )
        .unwrap();
        let store = SettingsStore::load_from_dir(&dir);
        let s = store.get();
        assert_eq!(s.version, SETTINGS_VERSION);
        assert_eq!(s.volume, 80.0, "v2 default volume must not be reset");
        let _ = fs::remove_dir_all(&dir);
    }
}
