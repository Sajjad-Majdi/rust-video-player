use serde::{Deserialize, Serialize};

use crate::core::command::SubSlot;
use crate::core::music::PlayMode;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoSize {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioTrack {
    pub id: i64,
    pub title: String,
    pub lang: Option<String>,
    pub codec: Option<String>,
    pub channels: Option<u32>,
    pub selected: bool,
    /// Sound from its own file next to the video.
    #[serde(default)]
    pub external_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubtitleTrack {
    pub id: i64,
    pub title: String,
    pub lang: Option<String>,
    pub external: bool,
    pub external_path: Option<String>,
    /// Shown at the bottom.
    pub selected: bool,
    /// Shown at the top (mpv's secondary subtitle).
    #[serde(default)]
    pub selected_top: bool,
    #[serde(default)]
    pub codec: Option<String>,
}

impl SubtitleTrack {
    /// Text without a look of its own (srt, vtt ...): the player draws it. Pictures (PGS, VobSub) and styled ASS are
    /// drawn by the engine; at the top ASS is shown as plain text too.
    pub fn plain_text(&self, top: bool) -> bool {
        match self.codec.as_deref().unwrap_or("") {
            "ass" | "ssa" => top,
            c => !(c.starts_with("hdmv") || c.starts_with("dvd") || c.starts_with("dvb") || c.starts_with("xsub") || c.contains("pgs")),
        }
    }
}

/// Complete read-only snapshot rendered by the UI layer and returned by the test pipe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayerState {
    pub path: Option<String>,
    pub title: String,
    pub duration: f64,
    pub position: f64,
    pub paused: bool,
    pub loading: bool,
    pub buffering: bool,
    pub eof_reached: bool,
    pub volume: f64,
    pub muted: bool,
    pub speed: f64,
    pub fullscreen: bool,
    pub always_on_top: bool,
    pub theme: String,
    pub audio_tracks: Vec<AudioTrack>,
    pub subtitle_tracks: Vec<SubtitleTrack>,
    pub video_size: Option<VideoSize>,
    /// Short user-facing English message (never raw engine text).
    pub error: Option<String>,
    pub playlist_index: Option<usize>,
    pub playlist_count: usize,
    /// The list was put in an own order by hand (not by name).
    #[serde(default)]
    pub playlist_moved: bool,
    pub has_prev: bool,
    pub has_next: bool,
    pub sub_margin_px: u32,
    pub engine_ready: bool,
    /// Subtitle delay in seconds.
    #[serde(default)]
    pub sub_delay: f64,
    /// Delay of the top subtitle in seconds.
    #[serde(default)]
    pub sub_delay_top: f64,
    /// Per-session uniform picture zoom (`0.5..=2.0`, `1.0` = 100%).
    #[serde(default = "default_video_scale")]
    pub video_zoom: f64,
    /// Per-session horizontal width multiplier (`0.5..=2.0`, `1.0` = 100%).
    #[serde(default = "default_video_scale")]
    pub video_scale_x: f64,
    /// Per-session vertical height multiplier (`0.5..=2.0`, `1.0` = 100%).
    #[serde(default = "default_video_scale")]
    pub video_scale_y: f64,
    /// The open file is a sound file: the music view shows instead of a picture.
    #[serde(default)]
    pub music: bool,
    /// What plays after a song.
    #[serde(default)]
    pub play_mode: PlayMode,
}

fn default_video_scale() -> f64 {
    1.0
}

impl Default for PlayerState {
    fn default() -> Self {
        Self {
            path: None,
            title: String::new(),
            duration: 0.0,
            position: 0.0,
            paused: true,
            loading: false,
            buffering: false,
            eof_reached: false,
            volume: 100.0,
            muted: false,
            speed: 1.0,
            fullscreen: false,
            always_on_top: false,
            theme: "dark".to_string(),
            audio_tracks: Vec::new(),
            subtitle_tracks: Vec::new(),
            video_size: None,
            error: None,
            playlist_index: None,
            playlist_count: 0,
            playlist_moved: false,
            has_prev: false,
            has_next: false,
            sub_margin_px: 0,
            engine_ready: false,
            sub_delay: 0.0,
            sub_delay_top: 0.0,
            video_zoom: 1.0,
            video_scale_x: 1.0,
            video_scale_y: 1.0,
            music: false,
            play_mode: PlayMode::default(),
        }
    }
}

impl PlayerState {
    /// True when media is actively playing (used for sleep inhibition).
    pub fn is_playing(&self) -> bool {
        self.path.is_some()
            && !self.paused
            && !self.loading
            && !self.eof_reached
            && self.error.is_none()
    }

    pub fn has_media(&self) -> bool {
        self.path.is_some()
    }

    pub fn has_custom_video_scale(&self) -> bool {
        (self.video_zoom - 1.0).abs() >= 0.005
            || (self.video_scale_x - 1.0).abs() >= 0.005
            || (self.video_scale_y - 1.0).abs() >= 0.005
    }

    pub fn selected_subtitle(&self) -> Option<&SubtitleTrack> {
        self.subtitle_tracks.iter().find(|t| t.selected)
    }

    pub fn selected_subtitle_in(&self, slot: SubSlot) -> Option<&SubtitleTrack> {
        match slot {
            SubSlot::Bottom => self.subtitle_tracks.iter().find(|t| t.selected),
            SubSlot::Top => self.subtitle_tracks.iter().find(|t| t.selected_top),
        }
    }

    pub fn selected_audio(&self) -> Option<&AudioTrack> {
        self.audio_tracks.iter().find(|t| t.selected)
    }

    /// Returns the next subtitle track id when cycling (`None` = subtitles off).
    /// Cycle order: track[0] -> track[1] -> ... -> None (off) -> track[0].
    pub fn next_subtitle_cycle_target(&self) -> Option<i64> {
        if self.subtitle_tracks.is_empty() {
            return None;
        }
        match self.subtitle_tracks.iter().position(|t| t.selected) {
            None => Some(self.subtitle_tracks[0].id),
            Some(idx) if idx + 1 < self.subtitle_tracks.len() => {
                Some(self.subtitle_tracks[idx + 1].id)
            }
            Some(_) => None,
        }
    }

    /// Returns the next audio track id when cycling (wraps around).
    pub fn next_audio_cycle_target(&self) -> Option<i64> {
        if self.audio_tracks.is_empty() {
            return None;
        }
        match self.audio_tracks.iter().position(|t| t.selected) {
            None => Some(self.audio_tracks[0].id),
            Some(idx) => Some(self.audio_tracks[(idx + 1) % self.audio_tracks.len()].id),
        }
    }

    /// Reset per-file fields when opening a new file.
    pub fn reset_for_new_file(&mut self, path: String, title: String) {
        self.path = Some(path);
        self.title = title;
        self.duration = 0.0;
        self.position = 0.0;
        self.loading = true;
        self.buffering = false;
        self.eof_reached = false;
        self.audio_tracks.clear();
        self.subtitle_tracks.clear();
        self.video_size = None;
        self.error = None;
        self.sub_delay = 0.0;
        self.sub_delay_top = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subtitle_cycling_includes_off_state() {
        let mut st = PlayerState::default();
        assert_eq!(st.next_subtitle_cycle_target(), None);

        st.subtitle_tracks = vec![
            SubtitleTrack {
                id: 1,
                title: "Persian".into(),
                lang: Some("fa".into()),
                external: true,
                external_path: Some("movie.fa.srt".into()),
                selected: false,
                selected_top: false, codec: None },
            SubtitleTrack {
                id: 2,
                title: "English".into(),
                lang: Some("en".into()),
                external: false,
                external_path: None,
                selected: false,
                selected_top: false, codec: None },
        ];

        // Off -> track 1
        assert_eq!(st.next_subtitle_cycle_target(), Some(1));

        // track 1 -> track 2
        st.subtitle_tracks[0].selected = true;
        assert_eq!(st.next_subtitle_cycle_target(), Some(2));

        // track 2 -> Off
        st.subtitle_tracks[0].selected = false;
        st.subtitle_tracks[1].selected = true;
        assert_eq!(st.next_subtitle_cycle_target(), None);
    }

    #[test]
    fn audio_cycling_wraps_around() {
        let mut st = PlayerState::default();
        st.audio_tracks = vec![
            AudioTrack {
                id: 1,
                title: "English".into(),
                lang: Some("en".into()),
                codec: Some("aac".into()),
                channels: Some(2),
                selected: true, external_path: None },
            AudioTrack {
                id: 2,
                title: "Persian Dub".into(),
                lang: Some("fa".into()),
                codec: Some("ac3".into()),
                channels: Some(6),
                selected: false, external_path: None },
        ];
        assert_eq!(st.next_audio_cycle_target(), Some(2));
        st.audio_tracks[0].selected = false;
        st.audio_tracks[1].selected = true;
        assert_eq!(st.next_audio_cycle_target(), Some(1));
    }

    #[test]
    fn state_json_round_trip() {
        let mut st = PlayerState::default();
        st.reset_for_new_file("C:\\movie.mkv".into(), "movie".into());
        st.loading = false;
        st.paused = false;
        st.duration = 123.5;
        st.position = 45.25;
        st.video_size = Some(VideoSize {
            width: 1920,
            height: 1080,
        });
        assert!(st.is_playing());

        let json = serde_json::to_string(&st).unwrap();
        let parsed: PlayerState = serde_json::from_str(&json).unwrap();
        assert_eq!(st, parsed);
    }
}
