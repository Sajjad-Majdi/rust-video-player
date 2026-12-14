use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub const APP_DATA_FOLDER_NAME: &str = "Rust Video Player";
pub const DATA_DIR_ENV: &str = "RVP_DATA_DIR";

/// Extensions treated as playable video files when scanning folders.
pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "mkv", "webm", "avi", "mov", "m4v", "ts", "m2ts", "wmv", "flv", "ogv", "mpg", "mpeg",
    "3gp",
];

/// Primary extensions registered with Windows "Open with" (`--register`).
pub const REGISTERED_VIDEO_EXTENSIONS: &[&str] = &[
    ".mp4", ".mkv", ".webm", ".avi", ".mov", ".m4v", ".ts", ".m2ts", ".wmv", ".flv", ".ogv",
    ".mpg", ".mpeg",
];

/// Supported external subtitle extensions.
pub const SUBTITLE_EXTENSIONS: &[&str] = &["srt", "ass", "ssa", "vtt"];
/// Subtitle extensions registered with Windows "Open with" and Default Apps (`--register`).
pub const REGISTERED_SUBTITLE_EXTENSIONS: &[&str] = &[".srt", ".ass", ".ssa", ".vtt"];
pub const AUDIO_EXTENSIONS: &[&str] = &[
    "mka", "m4a", "m4b", "mp3", "mp2", "aac", "ac3", "eac3", "dts", "flac", "ogg", "oga", "opus",
    "wav", "wma", "aiff", "aif", "ape", "wv", "amr", "mpc", "tta",
];
/// Music extensions registered with Windows "Open with" and Default Apps (`--register`).
pub const REGISTERED_AUDIO_EXTENSIONS: &[&str] = &[
    ".mp3", ".m4a", ".m4b", ".flac", ".ogg", ".oga", ".opus", ".wav", ".wma", ".aac", ".mka",
    ".aiff", ".aif", ".ape", ".wv", ".mp2", ".amr", ".mpc", ".tta", ".ac3", ".eac3", ".dts",
];

/// Resolve the application data directory.
/// Priority:
/// 1. `RVP_DATA_DIR` environment variable (when non-empty; used by tests)
/// 2. `%APPDATA%\Rust Video Player`
/// 3. OS temp directory fallback (`<temp>\Rust Video Player`)
pub fn data_dir() -> PathBuf {
    data_dir_with_env(|key| env::var_os(key).map(PathBuf::from))
}

pub fn data_dir_with_env<F>(mut get_env: F) -> PathBuf
where
    F: FnMut(&str) -> Option<PathBuf>,
{
    if let Some(custom) = get_env(DATA_DIR_ENV) {
        if !custom.as_os_str().is_empty() {
            return custom;
        }
    }
    if let Some(appdata) = get_env("APPDATA") {
        if !appdata.as_os_str().is_empty() {
            return appdata.join(APP_DATA_FOLDER_NAME);
        }
    }
    env::temp_dir().join(APP_DATA_FOLDER_NAME)
}

/// Directory for transcoded UTF-8 copies of non-UTF-8 external subtitles.
pub fn subtitle_cache_dir(base_data_dir: &Path) -> PathBuf {
    base_data_dir.join("sub_cache")
}

/// Directory for libmpv GPU shader cache files (speeds up startup by avoiding recompilation).
pub fn shader_cache_dir(base_data_dir: &Path) -> PathBuf {
    base_data_dir.join("shader_cache")
}

/// Best-effort size/count cap for a cache directory (deletes oldest files first).
pub fn prune_cache_dir(dir: &Path, max_bytes: u64, max_files: usize) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total: u64 = 0;
    for entry in rd.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let len = meta.len();
        let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        total = total.saturating_add(len);
        files.push((entry.path(), len, mtime));
    }
    if total <= max_bytes && files.len() <= max_files {
        return;
    }
    // Oldest first.
    files.sort_by_key(|(_, _, t)| *t);
    let mut remaining = files.len();
    for (path, len, _) in files {
        if total <= max_bytes && remaining <= max_files {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
            remaining = remaining.saturating_sub(1);
        }
    }
}

/// Returns true if `path` has a recognized video extension (case-insensitive).
pub fn is_video_path(path: &Path) -> bool {
    has_extension_in(path, VIDEO_EXTENSIONS)
}

/// Returns true if `path` has a recognized external subtitle extension (case-insensitive).
pub fn is_subtitle_path(path: &Path) -> bool {
    has_extension_in(path, SUBTITLE_EXTENSIONS)
}

/// Returns true if `path` is a sound file that can be played with a video.
pub fn is_audio_path(path: &Path) -> bool {
    has_extension_in(path, AUDIO_EXTENSIONS)
}

fn has_extension_in(path: &Path, list: &[&str]) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    list.iter().any(|candidate| ext.eq_ignore_ascii_case(candidate))
}

/// Derive a clean human-readable title from a media path.
pub fn display_title(path: &Path) -> String {
    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
        if !stem.is_empty() {
            return stem.to_string();
        }
    }
    if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
        if !name.is_empty() {
            return name.to_string();
        }
    }
    path.to_string_lossy().into_owned()
}

/// Normalize a path into a canonical case-insensitive Windows key for resume & playlist matching.
/// Avoids blocking `fs::canonicalize` (disk/UNC handle open) when `path` is already a clean absolute path.
pub fn normalize_path_key(path: &Path) -> String {
    if is_clean_absolute_path(path) {
        return normalize_path_str(&path.to_string_lossy());
    }
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    normalize_path_str(&resolved.to_string_lossy())
}

fn is_clean_absolute_path(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    let Some(s) = path.to_str() else {
        return false;
    };
    // 8.3 short paths (e.g. PROGRA~1) still need canonicalization so keys match full paths.
    if s.contains('~') {
        return false;
    }
    for comp in path.components() {
        if matches!(comp, Component::CurDir | Component::ParentDir) {
            return false;
        }
    }
    true
}

pub fn normalize_path_str(raw: &str) -> String {
    let stripped = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.to_string()
    };
    stripped.replace('/', "\\").to_lowercase()
}

/// Write `bytes` atomically to `path` via a sibling temporary file and rename.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("data");
    let pid = std::process::id();
    let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = path.with_file_name(format!(".{file_name}.{pid}.{seq}.tmp"));

    {
        let mut f = fs::File::create(&tmp_path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }

    match fs::rename(&tmp_path, path) {
        Ok(()) => Ok(()),
        Err(_) => {
            // Fallback for locked or existing targets on Windows filesystems.
            let _ = fs::remove_file(path);
            let res = fs::rename(&tmp_path, path);
            if res.is_err() {
                let _ = fs::remove_file(&tmp_path);
            }
            res
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn make_temp_dir(label: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!(
            "rvp_paths_test_{}_{}_{}",
            label,
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn data_dir_prefers_rvp_override_over_appdata() {
        let dir = data_dir_with_env(|k| match k {
            DATA_DIR_ENV => Some(PathBuf::from(r"C:\Temp\custom_rvp")),
            "APPDATA" => Some(PathBuf::from(r"C:\Users\Alice\AppData\Roaming")),
            _ => None,
        });
        assert_eq!(dir, PathBuf::from(r"C:\Temp\custom_rvp"));
    }

    #[test]
    fn data_dir_uses_appdata_when_override_empty_or_absent() {
        let dir = data_dir_with_env(|k| match k {
            DATA_DIR_ENV => Some(PathBuf::from("")),
            "APPDATA" => Some(PathBuf::from(r"C:\Users\Alice\AppData\Roaming")),
            _ => None,
        });
        assert_eq!(
            dir,
            PathBuf::from(r"C:\Users\Alice\AppData\Roaming").join(APP_DATA_FOLDER_NAME)
        );
    }

    #[test]
    fn extension_checks_are_case_insensitive() {
        assert!(is_video_path(Path::new("movie.MKV")));
        assert!(is_video_path(Path::new("clip.Mp4")));
        assert!(is_video_path(Path::new("demo.webm")));
        assert!(is_video_path(Path::new("old.AVI")));
        assert!(is_video_path(Path::new("cam.MOV")));
        assert!(!is_video_path(Path::new("subs.srt")));
        assert!(!is_video_path(Path::new("no_ext")));

        assert!(is_subtitle_path(Path::new("movie.SRT")));
        assert!(is_subtitle_path(Path::new("movie.fa.ass")));
        assert!(is_subtitle_path(Path::new("movie.ssa")));
        assert!(is_subtitle_path(Path::new("movie.VTT")));
        assert!(!is_subtitle_path(Path::new("movie.mkv")));
    }

    #[test]
    fn normalize_strips_extended_prefixes_and_lowercases() {
        assert_eq!(
            normalize_path_str(r"\\?\C:\Videos/My Movie.MKV"),
            r"c:\videos\my movie.mkv"
        );
        assert_eq!(
            normalize_path_str(r"\\?\UNC\Server\Share/Ep1.mp4"),
            r"\\server\share\ep1.mp4"
        );
    }

    #[test]
    fn display_title_extracts_stem() {
        assert_eq!(display_title(Path::new(r"D:\Films\Dune.2021.mkv")), "Dune.2021");
        assert_eq!(display_title(Path::new("standalone")), "standalone");
    }

    #[test]
    fn write_atomic_creates_and_replaces_file() {
        let dir = make_temp_dir("atomic");
        let target = dir.join("nested").join("settings.json");

        write_atomic(&target, b"first").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"first");

        write_atomic(&target, b"second_version").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"second_version");

        let _ = fs::remove_dir_all(&dir);
    }
}
