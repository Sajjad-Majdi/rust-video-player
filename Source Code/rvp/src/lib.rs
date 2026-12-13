pub mod core;

pub use crate::core::command::{
    clamp_speed, clamp_volume, Command, SeekMode, SubSlot, MAX_SPEED, MIN_SPEED, SPEED_STEP, VOLUME_STEP,
};
pub use crate::core::keymap::{BindingCondition, KeyBinding, KeyCode, Keymap, Modifiers};
pub use crate::core::paths::{
    data_dir, display_title, is_subtitle_path, is_audio_path, is_video_path, normalize_path_key, write_atomic,
    AUDIO_EXTENSIONS, REGISTERED_SUBTITLE_EXTENSIONS, REGISTERED_VIDEO_EXTENSIONS,
    SUBTITLE_EXTENSIONS, VIDEO_EXTENSIONS,
};
pub use crate::core::playlist::{
    natural_cmp_ci, FolderOrderEntry, FolderPlaylist, PlaylistOrderStore,
    PLAYLIST_ORDER_MAX_FOLDERS,
};
pub use crate::core::resume::{
    should_resume, PeriodicSaver, ResumeEntry, ResumeStore, RESUME_MAX_ENTRIES, RESUME_MAX_RATIO,
    RESUME_MIN_SECONDS, RESUME_SAVE_INTERVAL_SECS,
};
pub use crate::core::settings::{Settings, SettingsStore, WindowBounds, SETTINGS_VERSION};
pub use crate::core::state::{AudioTrack, PlayerState, SubtitleTrack, VideoSize};
pub use crate::core::subtitles::{
    decode_subtitle_bytes, detect_encoding, detect_language_from_filename,
    discover_external_subtitles, normalize_language_tag, prepare_utf8_subtitle_file,
    DetectedEncoding, DiscoveredSubtitle, PreparedSubtitle,
};
