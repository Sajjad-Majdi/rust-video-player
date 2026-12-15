use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::core::music::PlayMode;
use crate::core::settings::Settings;

pub const MIN_VOLUME: f64 = 0.0;
pub const MAX_VOLUME: f64 = 200.0;
pub const VOLUME_STEP: f64 = 5.0;

pub const MIN_SPEED: f64 = 0.25;
pub const MAX_SPEED: f64 = 4.0;
pub const SPEED_STEP: f64 = 0.1;

pub const MIN_VIDEO_SCALE: f64 = 0.5;
pub const MAX_VIDEO_SCALE: f64 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeekMode {
    Exact,
    Keyframe,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Command {
    /// Open native file picker to select a video.
    OpenDialog,
    /// Open a specific video file.
    OpenFile { path: PathBuf },
    /// Toggle play/pause.
    TogglePause,
    /// Explicitly pause or resume.
    SetPaused { paused: bool },
    /// Seek to an absolute timestamp in seconds.
    SeekAbs { seconds: f64, mode: SeekMode },
    /// Seek relative to the current timestamp by `seconds`.
    SeekRel { seconds: f64, mode: SeekMode },
    /// Step one video frame forward or backward (intended when paused).
    FrameStep { forward: bool },
    /// Set volume in `0.0..=100.0`.
    SetVolume { volume: f64 },
    /// Adjust volume relatively (clamped to `0.0..=100.0`).
    AdjustVolume { delta: f64 },
    /// Toggle mute state.
    ToggleMute,
    /// Explicitly set mute state.
    SetMuted { muted: bool },
    /// Set playback speed (clamped to `0.25..=4.0`).
    SetSpeed { speed: f64 },
    /// Adjust playback speed relatively (clamped to `0.25..=4.0`).
    AdjustSpeed { delta: f64 },
    /// Reset playback speed to `1.0`.
    ResetSpeed,
    /// Toggle borderless fullscreen.
    ToggleFullscreen,
    /// Explicitly enter or leave borderless fullscreen.
    SetFullscreen { fullscreen: bool },
    /// Select a subtitle track by engine id, or `None` to disable subtitles.
    SelectSub { id: Option<i64> },
    /// Cycle to the next subtitle track (including off).
    CycleSub,
    /// Open native file picker to attach an external subtitle file.
    AddSubDialog,
    /// Attach an external subtitle file directly.
    AddSubFile { path: PathBuf },
    /// Select an audio track by engine id.
    SelectAudio { id: i64 },
    /// Cycle to the next audio track.
    CycleAudio,
    /// Play next video in the current folder playlist.
    Next,
    /// Play previous video in the current folder playlist.
    Prev,
    /// Play a specific 0-based entry in the current folder playlist.
    PlayPlaylistIndex { index: usize },
    /// Reserve vertical pixels above the bottom edge so subtitles sit above the control bar.
    SetSubMargin { margin_px: u32 },
    /// Persist a new UI theme identifier.
    SetTheme { theme_id: String },
    /// Persist updated settings from the UI settings screen.
    UpdateSettings { settings: Settings },
    /// Toggle always-on-top window state.
    ToggleAlwaysOnTop,
    /// Capture the current video frame to a PNG path (used by tests / tools).
    Screenshot { path: PathBuf },
    /// Dismiss the current error message.
    ClearError,
    /// Close the application cleanly.
    Quit,
    /// Subtitle delay in seconds (absolute / relative, steps of 0.1 s).
    SetSubDelay { seconds: f64 },
    AdjustSubDelay { delta: f64 },
    /// Stop playback and go back to the start screen.
    CloseVideo,
    /// Open Explorer with the current file selected.
    RevealInFolder,
    /// Remove one entry from "Continue watching" (resume store).
    RemoveRecent { path: PathBuf },
    /// Window control from the custom frame.
    WindowMinimize,
    WindowToggleMaximize,
    WindowClose,
    /// Start a native window move (drag on the video area); ignored in fullscreen.
    WindowStartDrag,
    /// Open the folder that holds the engine DLL (engine-missing card), and retry loading it.
    OpenAppFolder,
    RetryEngine,
    /// Online subtitles: search for the current video in the subtitle languages.
    SubsSearch,
    /// Download result `index` of the last search, then load and show it in `slot`.
    SubsDownload { index: usize, slot: SubSlot },
    /// Add or remove a language (ISO 639-1) from the subtitle languages.
    SubsToggleLang { lang: String },
    /// Load the suggested subtitle / hide the suggestion card.
    SubsAcceptSuggestion,
    SubsDismissSuggestion,
    /// Match the external subtitle of `slot` to the audio (fixes offset, frame rate and cuts).
    SubsAutoSync { slot: SubSlot },
    SubsCancelSync,
    /// Put back the subtitle as it was before the last auto sync.
    SubsUndoSync { slot: SubSlot },
    /// Two subtitles at once: the same actions as SelectSub / AddSubFile / AddSubDialog / delay, for one place.
    SelectSubIn { slot: SubSlot, id: Option<i64> },
    AddSubFileIn { slot: SubSlot, path: PathBuf },
    AddSubDialogIn { slot: SubSlot },
    /// Sound from another file: pick it, or add and play `path`.
    AddAudioDialog,
    AddAudioFile { path: PathBuf },
    AdjustSubDelayIn { slot: SubSlot, delta: f64 },
    SetSubDelayIn { slot: SubSlot, seconds: f64 },
    /// Bottom subtitle goes to the top and the other way round.
    SwapSubs,
    /// Move one playlist entry (indexes before the move; `to` is its index after the move).
    PlaylistMove { from: usize, to: usize },
    /// Order the playlist by file name again.
    PlaylistSort,
    /// Ask the update server now (also shows a version hidden by "Later").
    UpdateCheck,
    /// Download the offered version and install it; when it is downloaded already, install at once.
    UpdateInstall,
    /// Hide the update card for a day.
    /// Open the file explorer at the folder of the video, to go on with another one.
    ChangeFolder,
    /// Live picture zoom and independent horizontal/vertical scale multipliers (`0.5..=2.0`, `1.0` = 100%).
    SetVideoTransform { zoom: f64, scale_x: f64, scale_y: f64 },
    /// What plays after a song (music only, remembered).
    SetPlayMode { mode: PlayMode },
}

/// Place of a subtitle on the picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum SubSlot {
    #[default]
    Bottom,
    Top,
}

/// Clamp volume into `[0.0, 100.0]`, falling back to `100.0` on NaN.
pub fn clamp_volume(v: f64) -> f64 {
    if !v.is_finite() {
        return 100.0;
    }
    v.clamp(MIN_VOLUME, MAX_VOLUME).round()
}

/// Clamp playback speed into `[0.25, 4.0]` and round to 2 decimal places.
pub fn clamp_speed(s: f64) -> f64 {
    if !s.is_finite() {
        return 1.0;
    }
    (s.clamp(MIN_SPEED, MAX_SPEED) * 100.0).round() / 100.0
}

/// Clamp a video zoom or axis scale factor into `[0.5, 2.0]` (50%..=200%). Finer than a pixel, so that it can move without steps.
pub fn clamp_video_scale(v: f64) -> f64 {
    if !v.is_finite() {
        return 1.0;
    }
    (v.clamp(MIN_VIDEO_SCALE, MAX_VIDEO_SCALE) * 1e4).round() / 1e4
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_and_speed_clamping() {
        assert_eq!(clamp_volume(-10.0), 0.0);
        assert_eq!(clamp_volume(250.0), 200.0);
        assert_eq!(clamp_volume(f64::NAN), 100.0);
        assert_eq!(clamp_volume(42.4), 42.0);

        assert_eq!(clamp_speed(0.05), 0.25);
        assert_eq!(clamp_speed(8.0), 4.0);
        assert_eq!(clamp_speed(f64::NAN), 1.0);
        assert_eq!(clamp_speed(1.0 + 0.25), 1.25);
    }

    #[test]
    fn command_json_serialization() {
        let cmd = Command::SeekRel {
            seconds: -5.0,
            mode: SeekMode::Exact,
        };
        let s = serde_json::to_string(&cmd).unwrap();
        let back: Command = serde_json::from_str(&s).unwrap();
        assert_eq!(cmd, back);
    }
}
