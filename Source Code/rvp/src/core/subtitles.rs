use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use crate::core::paths::{is_audio_path, is_subtitle_path, is_video_path, normalize_path_key};
use crate::core::playlist::natural_cmp_ci;

const MAX_SUBTITLE_BYTES: u64 = 16 * 1024 * 1024; // 16 MiB safety cap

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DetectedEncoding {
    Utf8Bom,
    Utf8,
    Utf16Le,
    Utf16Be,
    Windows1256,
    Windows1252,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredSubtitle {
    pub path: PathBuf,
    pub language: Option<String>,
    pub title: String,
    pub is_exact_match: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedSubtitle {
    pub original_path: PathBuf,
    pub load_path: PathBuf,
    pub encoding: DetectedEncoding,
    pub transcoded: bool,
}

/// Official Windows-1256 Unicode mapping table for bytes `0x80..=0xFF`.
#[rustfmt::skip]
const CP1256_HIGH: [char; 128] = [
    // 0x80..=0x8F
    '\u{20AC}', '\u{067E}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0679}', '\u{2039}', '\u{0152}', '\u{0686}', '\u{0698}', '\u{0688}',
    // 0x90..=0x9F
    '\u{06AF}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{06A9}', '\u{2122}', '\u{0691}', '\u{203A}', '\u{0153}', '\u{200C}', '\u{200D}', '\u{06BA}',
    // 0xA0..=0xAF
    '\u{00A0}', '\u{060C}', '\u{00A2}', '\u{00A3}', '\u{00A4}', '\u{00A5}', '\u{00A6}', '\u{00A7}',
    '\u{00A8}', '\u{00A9}', '\u{06BE}', '\u{00AB}', '\u{00AC}', '\u{00AD}', '\u{00AE}', '\u{00AF}',
    // 0xB0..=0xBF
    '\u{00B0}', '\u{00B1}', '\u{00B2}', '\u{00B3}', '\u{00B4}', '\u{00B5}', '\u{00B6}', '\u{00B7}',
    '\u{00B8}', '\u{00B9}', '\u{061B}', '\u{00BB}', '\u{00BC}', '\u{00BD}', '\u{00BE}', '\u{061F}',
    // 0xC0..=0xCF
    '\u{06C1}', '\u{0621}', '\u{0622}', '\u{0623}', '\u{0624}', '\u{0625}', '\u{0626}', '\u{0627}',
    '\u{0628}', '\u{0629}', '\u{062A}', '\u{062B}', '\u{062C}', '\u{062D}', '\u{062E}', '\u{062F}',
    // 0xD0..=0xDF
    '\u{0630}', '\u{0631}', '\u{0632}', '\u{0633}', '\u{0634}', '\u{0635}', '\u{0636}', '\u{00D7}',
    '\u{0637}', '\u{0638}', '\u{0639}', '\u{063A}', '\u{0640}', '\u{0641}', '\u{0642}', '\u{0643}',
    // 0xE0..=0xEF
    '\u{00E0}', '\u{0644}', '\u{00E2}', '\u{0645}', '\u{0646}', '\u{0647}', '\u{0648}', '\u{00E7}',
    '\u{00E8}', '\u{00E9}', '\u{00EA}', '\u{00EB}', '\u{0649}', '\u{064A}', '\u{00EE}', '\u{00EF}',
    // 0xF0..=0xFF
    '\u{064B}', '\u{064C}', '\u{064D}', '\u{064E}', '\u{00F4}', '\u{064F}', '\u{0650}', '\u{00F7}',
    '\u{0651}', '\u{00F9}', '\u{0652}', '\u{00FB}', '\u{00FC}', '\u{200E}', '\u{200F}', '\u{06D2}',
];

/// Windows-1252 Unicode mapping for bytes `0x80..=0x9F` (`0xA0..=0xFF` map 1:1 to U+00A0..U+00FF).
#[rustfmt::skip]
pub(crate) const CP1252_80_9F: [char; 32] = [
    '\u{20AC}', '\u{FFFD}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{FFFD}', '\u{017D}', '\u{FFFD}',
    '\u{FFFD}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{FFFD}', '\u{017E}', '\u{0178}',
];

fn is_cp1256_arabic_letter(b: u8) -> bool {
    matches!(
        b,
        0x81 | 0x8A
            | 0x8D
            | 0x8E
            | 0x8F
            | 0x90
            | 0x98
            | 0x9A
            | 0x9F
            | 0xAA
            | 0xC0..=0xD6
            | 0xD8..=0xDB
            | 0xDD..=0xDF
            | 0xE1
            | 0xE3..=0xE6
            | 0xEC
            | 0xED
            | 0xFF
    )
}

/// Bytes valid as Persian letters or ZWNJ in CP1256 that are undefined in CP1252.
fn is_cp1256_exclusive(b: u8) -> bool {
    matches!(b, 0x81 | 0x8D | 0x90 | 0x9D)
}

/// Detect the text encoding of raw subtitle file bytes.
/// Order: UTF-8 BOM -> UTF-16 BOM -> BOMless UTF-16 NUL heuristic -> valid UTF-8
/// -> Windows-1256 (Persian/Arabic heuristic) -> Windows-1252 fallback.
pub fn detect_encoding(bytes: &[u8]) -> DetectedEncoding {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) && std::str::from_utf8(&bytes[3..]).is_ok() {
        return DetectedEncoding::Utf8Bom;
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return DetectedEncoding::Utf16Le;
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return DetectedEncoding::Utf16Be;
    }

    // BOMless UTF-16 detection before UTF-8 check (since NUL bytes are technically valid UTF-8).
    if bytes.len() >= 4 && bytes.len() % 2 == 0 {
        let sample = &bytes[..bytes.len().min(512)];
        let pairs = sample.len() / 2;
        let mut even_zeros = 0usize;
        let mut odd_zeros = 0usize;
        for chunk in sample.chunks_exact(2) {
            if chunk[0] == 0 {
                even_zeros += 1;
            }
            if chunk[1] == 0 {
                odd_zeros += 1;
            }
        }
        if odd_zeros >= 4 && odd_zeros * 4 >= pairs && even_zeros == 0 {
            return DetectedEncoding::Utf16Le;
        }
        if even_zeros >= 4 && even_zeros * 4 >= pairs && odd_zeros == 0 {
            return DetectedEncoding::Utf16Be;
        }
    }

    if std::str::from_utf8(bytes).is_ok() {
        return DetectedEncoding::Utf8;
    }

    if looks_like_cp1256(bytes) {
        return DetectedEncoding::Windows1256;
    }

    DetectedEncoding::Windows1252
}

/// Heuristic: true when raw 8-bit bytes look like Windows-1256 (Persian/Arabic) rather than Western Latin.
pub(crate) fn looks_like_cp1256(bytes: &[u8]) -> bool {
    let mut high_bytes = 0usize;
    let mut arabic_letters = 0usize;
    let mut exclusive_cp1256 = 0usize;
    let mut arabic_adj_pairs = 0usize;
    let mut ascii_adj_high = 0usize;

    for (i, &b) in bytes.iter().enumerate() {
        if b < 0x80 {
            continue;
        }
        high_bytes += 1;

        if is_cp1256_exclusive(b) {
            exclusive_cp1256 += 1;
        }
        if is_cp1256_arabic_letter(b) {
            arabic_letters += 1;
        }

        let prev = i.checked_sub(1).map(|idx| bytes[idx]);
        let next = bytes.get(i + 1).copied();

        if let Some(p) = prev {
            let cur_word = is_cp1256_arabic_letter(b) || b == 0x9D;
            let prev_word = is_cp1256_arabic_letter(p) || p == 0x9D;
            if cur_word && prev_word {
                arabic_adj_pairs += 1;
            }
        }

        let prev_is_ascii_alpha = prev.map(|p| p.is_ascii_alphabetic()).unwrap_or(false);
        let next_is_ascii_alpha = next.map(|n| n.is_ascii_alphabetic()).unwrap_or(false);
        if prev_is_ascii_alpha || next_is_ascii_alpha {
            ascii_adj_high += 1;
        }
    }

    if exclusive_cp1256 > 0 && arabic_letters >= 2 {
        return true;
    }
    arabic_adj_pairs >= 1
        && arabic_letters * 2 >= high_bytes
        && arabic_adj_pairs > ascii_adj_high
}

/// Decode subtitle bytes into a UTF-8 `String` and report the detected encoding.
pub fn decode_subtitle_bytes(bytes: &[u8]) -> (String, DetectedEncoding) {
    let enc = detect_encoding(bytes);
    let text = match enc {
        DetectedEncoding::Utf8Bom => String::from_utf8_lossy(&bytes[3..]).into_owned(),
        DetectedEncoding::Utf8 => String::from_utf8_lossy(bytes).into_owned(),
        DetectedEncoding::Utf16Le => {
            let body = bytes.strip_prefix(&[0xFF, 0xFE]).unwrap_or(bytes);
            decode_utf16_bytes(body, true)
        }
        DetectedEncoding::Utf16Be => {
            let body = bytes.strip_prefix(&[0xFE, 0xFF]).unwrap_or(bytes);
            decode_utf16_bytes(body, false)
        }
        DetectedEncoding::Windows1256 => decode_cp1256(bytes),
        DetectedEncoding::Windows1252 => decode_cp1252(bytes),
    };
    (text, enc)
}

fn decode_utf16_bytes(bytes: &[u8], little_endian: bool) -> String {
    let units = bytes.chunks_exact(2).map(|c| {
        if little_endian {
            u16::from_le_bytes([c[0], c[1]])
        } else {
            u16::from_be_bytes([c[0], c[1]])
        }
    });
    char::decode_utf16(units)
        .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

pub(crate) fn decode_cp1256(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        if b < 0x80 {
            out.push(b as char);
        } else {
            out.push(CP1256_HIGH[(b - 0x80) as usize]);
        }
    }
    out
}

pub(crate) fn decode_cp1252(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() + bytes.len() / 8);
    for &b in bytes {
        if b < 0x80 {
            out.push(b as char);
        } else if b < 0xA0 {
            out.push(CP1252_80_9F[(b - 0x80) as usize]);
        } else {
            out.push(b as char);
        }
    }
    out
}

/// Ensure an external subtitle file is readable as UTF-8 by libmpv.
/// UTF-8 files (with or without BOM) are returned as-is.
/// Non-UTF-8 files (Windows-1256, Windows-1252, UTF-16) are transcoded to a cached UTF-8 copy
/// preserving the original file extension so format detection stays intact.
pub fn prepare_utf8_subtitle_file(src: &Path, cache_dir: &Path) -> io::Result<PreparedSubtitle> {
    let meta = fs::metadata(src)?;
    if meta.len() > MAX_SUBTITLE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "subtitle file exceeds 16 MiB safety limit",
        ));
    }

    let bytes = fs::read(src)?;
    let enc = detect_encoding(&bytes);
    if matches!(enc, DetectedEncoding::Utf8 | DetectedEncoding::Utf8Bom) {
        return Ok(PreparedSubtitle {
            original_path: src.to_path_buf(),
            load_path: src.to_path_buf(),
            encoding: enc,
            transcoded: false,
        });
    }

    let (mut utf8_text, _) = decode_subtitle_bytes(&bytes);
    // Old Persian subtitles in Windows-1256 use the Arabic yeh/kaf (cp1256 has no Persian ones); show Persian letters
    // unless the file is marked Arabic.
    if enc == DetectedEncoding::Windows1256 && !is_arabic_tagged(src) {
        utf8_text = persianize_letters(&utf8_text);
    }
    fs::create_dir_all(cache_dir)?;

    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let key = format!("{}|{}|{}", normalize_path_key(src), meta.len(), mtime);
    let hash = fnv1a_64(key.as_bytes());
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_else(|| "srt".to_string());
    let dst = cache_dir.join(format!("{hash:016x}.{ext}"));
    fs::write(&dst, utf8_text.as_bytes())?;

    Ok(PreparedSubtitle {
        original_path: src.to_path_buf(),
        load_path: dst,
        encoding: enc,
        transcoded: true,
    })
}

fn is_arabic_tagged(src: &Path) -> bool {
    let name = src.file_name().and_then(|n| n.to_str()).unwrap_or("").to_lowercase();
    name.split('.').any(|part| part == "ar" || part == "ara" || part == "arabic")
}

/// Arabic yeh (U+064A) -> Persian yeh (U+06CC), Arabic kaf (U+0643) -> Persian kaf (U+06A9).
pub fn persianize_letters(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\u{064A}' => '\u{06CC}',
            '\u{0643}' => '\u{06A9}',
            other => other,
        })
        .collect()
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Normalize a language code or name token into a canonical ISO-639-1 tag when known.
pub fn normalize_language_tag(token: &str) -> Option<&'static str> {
    match token.trim().to_ascii_lowercase().as_str() {
        "fa" | "per" | "fas" | "persian" | "farsi" => Some("fa"),
        "en" | "eng" | "english" => Some("en"),
        "ar" | "ara" | "arabic" => Some("ar"),
        "fr" | "fre" | "fra" | "french" => Some("fr"),
        "de" | "ger" | "deu" | "german" => Some("de"),
        "es" | "spa" | "spanish" => Some("es"),
        "tr" | "tur" | "turkish" => Some("tr"),
        "ru" | "rus" | "russian" => Some("ru"),
        "ja" | "jpn" | "japanese" => Some("ja"),
        "ko" | "kor" | "korean" => Some("ko"),
        "zh" | "chi" | "zho" | "chinese" => Some("zh"),
        "it" | "ita" | "italian" => Some("it"),
        "pt" | "por" | "portuguese" => Some("pt"),
        "hi" | "hin" | "hindi" => Some("hi"),
        "ur" | "urd" | "urdu" => Some("ur"),
        "ku" | "kur" | "kurdish" => Some("ku"),
        _ => None,
    }
}

/// Extract a language tag from a subtitle file stem relative to the video stem.
/// Examples: `("movie.fa", "movie")` -> `Some("fa")`, `("movie.per.forced", "movie")` -> `Some("fa")`.
pub fn detect_language_from_filename(sub_stem: &str, video_stem: &str) -> Option<String> {
    let lower_sub = sub_stem.to_lowercase();
    let lower_vid = video_stem.to_lowercase();
    let remainder = if let Some(rest) = lower_sub.strip_prefix(&lower_vid) {
        rest
    } else {
        &lower_sub
    };

    for tok in remainder
        .split(|c: char| matches!(c, '.' | '_' | '-' | ' ' | '(' | ')' | '[' | ']'))
        .rev()
    {
        if tok.is_empty() {
            continue;
        }
        if let Some(norm) = normalize_language_tag(tok) {
            return Some(norm.to_string());
        }
    }
    None
}

/// Which of the files beside the video is shown at the start. A file that only has the name of the video was put there
/// for it and counts like the first language. `shown` is the language of the subtitle the video shows by itself
/// (`None` = it shows nothing); a file wins when its language is as good.
pub fn choose_external_sub<'a>(
    subs: impl Iterator<Item = &'a DiscoveredSubtitle>,
    preferred: &[String],
    shown: Option<Option<&str>>,
) -> Option<usize> {
    let rank = |lang: Option<&str>| {
        let lang = lang.map(|l| normalize_language_tag(l).unwrap_or(l));
        preferred.iter().position(|p| lang.is_some_and(|l| l.eq_ignore_ascii_case(p))).unwrap_or(usize::MAX)
    };
    let (i, r) = subs
        .enumerate()
        .map(|(i, d)| (i, if d.is_exact_match && d.language.is_none() { 0 } else { rank(d.language.as_deref()) }))
        .min_by_key(|(_, r)| *r)?;
    match shown {
        None => Some(i),
        Some(lang) => (r != usize::MAX && r <= rank(lang)).then_some(i),
    }
}

fn stem_matches_video(sub_stem_lower: &str, video_stem_lower: &str) -> Option<bool> {
    if sub_stem_lower == video_stem_lower {
        return Some(true);
    }
    if let Some(rest) = sub_stem_lower.strip_prefix(video_stem_lower) {
        if let Some(first) = rest.chars().next() {
            if matches!(first, '.' | '_' | '-' | ' ' | '(' | '[') {
                return Some(false);
            }
        }
    }
    None
}

/// Sound files next to the video with its name (`Film.mka`, `Film.fa.mp3`): a dubbed voice in its own file.
pub fn discover_external_audio(video_path: &Path) -> Vec<(PathBuf, Option<String>)> {
    let (Some(parent), Some(video_stem)) = (video_path.parent(), video_path.file_stem().and_then(|s| s.to_str())) else {
        return Vec::new();
    };
    let video_stem_lower = video_stem.to_lowercase();
    let mut found: Vec<(PathBuf, Option<String>)> = fs::read_dir(parent)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
        .map(|e| e.path())
        .filter(|p| is_audio_path(p))
        .filter_map(|p| {
            let stem = p.file_stem()?.to_str()?.to_owned();
            stem_matches_video(&stem.to_lowercase(), &video_stem_lower)?;
            Some((p, detect_language_from_filename(&stem, video_stem)))
        })
        .collect();
    found.sort_by(|a, b| natural_cmp_ci(&a.0.to_string_lossy(), &b.0.to_string_lossy()));
    found
}

/// Discover external subtitle files next to `video_path` and inside `Subs/` or `Subtitles/`.
pub fn discover_external_subtitles(video_path: &Path) -> Vec<DiscoveredSubtitle> {
    let Some(parent) = video_path.parent() else {
        return Vec::new();
    };
    let Some(video_stem) = video_path.file_stem().and_then(|s| s.to_str()) else {
        return Vec::new();
    };
    if video_stem.is_empty() {
        return Vec::new();
    }
    let video_stem_lower = video_stem.to_lowercase();

    // Count sibling video files to know whether generic names inside Subs/ (e.g. "Persian.srt")
    // unambiguously belong to this single movie.
    let single_video_in_dir = fs::read_dir(parent)
        .ok()
        .map(|rd| {
            rd.flatten()
                .filter(|e| {
                    e.file_type().map(|ft| ft.is_file()).unwrap_or(false)
                        && is_video_path(&e.path())
                })
                .take(2)
                .count()
                <= 1
        })
        .unwrap_or(false);

    let mut found = Vec::new();
    let mut seen = HashSet::new();

    // 1. Direct siblings next to the video file.
    if let Ok(rd) = fs::read_dir(parent) {
        for entry in rd.flatten() {
            let path = entry.path();
            if !entry.file_type().map(|ft| ft.is_file()).unwrap_or(false)
                || !is_subtitle_path(&path)
            {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()).map(str::to_owned) else {
                continue;
            };
            if let Some(exact) = stem_matches_video(&stem.to_lowercase(), &video_stem_lower) {
                push_unique(&mut found, &mut seen, path, &stem, video_stem, exact);
            }
        }
    }

    // 2. `Subs/` and `Subtitles/` subfolders (case-insensitive) plus `<Subs>/<video_stem>/`.
    if let Ok(rd) = fs::read_dir(parent) {
        for entry in rd.flatten() {
            if !entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false) {
                continue;
            }
            let dir_name = entry.file_name();
            let Some(name_str) = dir_name.to_str() else {
                continue;
            };
            if !name_str.eq_ignore_ascii_case("subs") && !name_str.eq_ignore_ascii_case("subtitles")
            {
                continue;
            }

            if let Ok(sub_rd) = fs::read_dir(entry.path()) {
                for sub_entry in sub_rd.flatten() {
                    let sub_path = sub_entry.path();
                    let Ok(ft) = sub_entry.file_type() else {
                        continue;
                    };

                    if ft.is_file() && is_subtitle_path(&sub_path) {
                        let Some(stem) = sub_path.file_stem().and_then(|s| s.to_str()).map(str::to_owned) else {
                            continue;
                        };
                        let stem_lower = stem.to_lowercase();
                        if let Some(exact) = stem_matches_video(&stem_lower, &video_stem_lower) {
                            push_unique(&mut found, &mut seen, sub_path, &stem, video_stem, exact);
                        } else if single_video_in_dir {
                            push_unique(&mut found, &mut seen, sub_path, &stem, video_stem, false);
                        }
                    } else if ft.is_dir() {
                        // Nested folder matching this video's stem, e.g. `Subs/<MovieName>/Persian.srt`.
                        let nested_name = sub_entry.file_name();
                        if nested_name
                            .to_str()
                            .map(|s| s.to_lowercase() == video_stem_lower)
                            .unwrap_or(false)
                        {
                            if let Ok(nested_rd) = fs::read_dir(&sub_path) {
                                for n_entry in nested_rd.flatten() {
                                    let n_path = n_entry.path();
                                    if n_entry.file_type().map(|f| f.is_file()).unwrap_or(false)
                                        && is_subtitle_path(&n_path)
                                    {
                                        let stem = n_path
                                            .file_stem()
                                            .and_then(|s| s.to_str())
                                            .unwrap_or("").to_owned();
                                        push_unique(
                                            &mut found,
                                            &mut seen,
                                            n_path,
                                            &stem,
                                            video_stem,
                                            false,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    found.sort_by(|a, b| {
        b.is_exact_match
            .cmp(&a.is_exact_match)
            .then_with(|| natural_cmp_ci(&a.title, &b.title))
            .then_with(|| a.path.cmp(&b.path))
    });

    found
}

fn push_unique(
    found: &mut Vec<DiscoveredSubtitle>,
    seen: &mut HashSet<String>,
    path: PathBuf,
    stem: &str,
    video_stem: &str,
    is_exact_match: bool,
) {
    let key = normalize_path_key(&path);
    if !seen.insert(key) {
        return;
    }
    let language = detect_language_from_filename(stem, video_stem);
    let title = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(stem)
        .to_string();
    found.push(DiscoveredSubtitle {
        path,
        language,
        title,
        is_exact_match,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn make_temp_dir(label: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "rvp_subs_test_{}_{}_{}",
            label,
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_best_file_beside_the_video_is_shown() {
        let f = |lang: Option<&str>, exact: bool| DiscoveredSubtitle { path: PathBuf::new(), language: lang.map(str::to_string), title: String::new(), is_exact_match: exact };
        let fa = ["fa".to_string()];
        let pick = |v: &[DiscoveredSubtitle], p: &[String], shown: Option<Option<&str>>| choose_external_sub(v.iter(), p, shown);
        let (en, per, same) = (f(Some("en"), false), f(Some("fa"), false), f(None, true));
        assert_eq!(pick(&[en.clone(), per.clone()], &fa, None), Some(1));
        assert_eq!(pick(&[en.clone()], &fa, None), Some(0), "better than nothing");
        assert_eq!(pick(&[en.clone()], &fa, Some(Some("per"))), None, "the film has Persian inside");
        assert_eq!(pick(&[en.clone()], &fa, Some(Some("eng"))), None);
        assert_eq!(pick(&[en.clone(), per], &fa, Some(Some("fas"))), Some(1), "the file wins");
        assert_eq!(pick(&[en, same], &fa, Some(Some("fa"))), Some(1), "same name as the film");
        assert_eq!(pick(&[], &fa, None), None);
    }

    #[test]
    fn detects_and_decodes_utf8_and_utf16() {
        let utf8 = "1\n00:00:01,000 --> 00:00:03,000\nسلام دنیا\n";
        let (decoded, enc) = decode_subtitle_bytes(utf8.as_bytes());
        assert_eq!(enc, DetectedEncoding::Utf8);
        assert_eq!(decoded, utf8);

        let mut bom = vec![0xEF, 0xBB, 0xBF];
        bom.extend_from_slice(utf8.as_bytes());
        let (decoded_bom, enc_bom) = decode_subtitle_bytes(&bom);
        assert_eq!(enc_bom, DetectedEncoding::Utf8Bom);
        assert_eq!(decoded_bom, utf8);

        let mut utf16le = vec![0xFF, 0xFE];
        for u in utf8.encode_utf16() {
            utf16le.extend_from_slice(&u.to_le_bytes());
        }
        let (decoded_16le, enc_16le) = decode_subtitle_bytes(&utf16le);
        assert_eq!(enc_16le, DetectedEncoding::Utf16Le);
        assert_eq!(decoded_16le, utf8);

        let mut utf16be = vec![0xFE, 0xFF];
        for u in utf8.encode_utf16() {
            utf16be.extend_from_slice(&u.to_be_bytes());
        }
        let (decoded_16be, enc_16be) = decode_subtitle_bytes(&utf16be);
        assert_eq!(enc_16be, DetectedEncoding::Utf16Be);
        assert_eq!(decoded_16be, utf8);
    }

    #[test]
    fn detects_and_decodes_persian_windows_1256() {
        // "1\r\n00:00:01,000 --> 00:00:04,000\r\nسلام، پچژگ کـتاب؟\r\n" in CP1256
        let mut raw = b"1\r\n00:00:01,000 --> 00:00:04,000\r\n".to_vec();
        // سلام، = D3 E1 C7 E3 A1
        raw.extend_from_slice(&[0xD3, 0xE1, 0xC7, 0xE3, 0xA1, b' ']);
        // پچژگ = 81 8D 8E 90
        raw.extend_from_slice(&[0x81, 0x8D, 0x8E, 0x90, b' ']);
        // می\u200Cخواهم = E3 ED 9D CE E6 C7 E5 E3
        raw.extend_from_slice(&[0xE3, 0xED, 0x9D, 0xCE, 0xE6, 0xC7, 0xE5, 0xE3, 0xBF]);
        raw.extend_from_slice(b"\r\n");

        let (text, enc) = decode_subtitle_bytes(&raw);
        assert_eq!(enc, DetectedEncoding::Windows1256);
        assert!(text.contains("سلام،"));
        assert!(text.contains("پچژگ"));
        assert!(text.contains("مي\u{200C}خواهم؟"));
    }

    #[test]
    fn distinguishes_windows_1252_from_windows_1256() {
        // French / German / English smart quotes in Windows-1252
        // "“Café” — übermäßig, año"
        let raw: &[u8] = b"1\r\n00:00:01,000 --> 00:00:04,000\r\n\x93Caf\xE9\x94 \x97 \xFCberm\xE4\xDFig, a\xF1o\r\n";
        let (text, enc) = decode_subtitle_bytes(raw);
        assert_eq!(enc, DetectedEncoding::Windows1252);
        assert!(text.contains("“Café” — übermäßig, año"));
    }

    #[test]
    fn prepares_utf8_cache_only_for_non_utf8_subtitles() {
        let dir = make_temp_dir("prepare");
        let cache = dir.join("cache");

        let utf8_path = dir.join("ok.srt");
        fs::write(&utf8_path, "1\n00:00:01,000 --> 00:00:02,000\nسلام\n").unwrap();
        let prep_utf8 = prepare_utf8_subtitle_file(&utf8_path, &cache).unwrap();
        assert!(!prep_utf8.transcoded);
        assert_eq!(prep_utf8.load_path, utf8_path);

        let cp1256_path = dir.join("persian.srt");
        let mut raw = b"1\r\n00:00:01,000 --> 00:00:02,000\r\n".to_vec();
        raw.extend_from_slice(&[0xD3, 0xE1, 0xC7, 0xE3, b'\r', b'\n']);
        fs::write(&cp1256_path, &raw).unwrap();

        let prep_1256 = prepare_utf8_subtitle_file(&cp1256_path, &cache).unwrap();
        assert!(prep_1256.transcoded);
        assert_eq!(prep_1256.encoding, DetectedEncoding::Windows1256);
        assert_eq!(prep_1256.load_path.extension().unwrap(), "srt");
        let cached = fs::read_to_string(&prep_1256.load_path).unwrap();
        assert!(cached.contains("سلام"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn discovers_matching_subtitles_and_subfolders() {
        let dir = make_temp_dir("discover");
        let video = dir.join("Movie.2024.mkv");
        fs::write(&video, b"").unwrap();
        fs::write(dir.join("Movie.2024.srt"), b"").unwrap();
        fs::write(dir.join("Movie.2024.fa.srt"), b"").unwrap();
        fs::write(dir.join("Movie.2024.per.ass"), b"").unwrap();
        fs::write(dir.join("Movie.2024.eng.vtt"), b"").unwrap();
        fs::write(dir.join("OtherMovie.fa.srt"), b"").unwrap();

        let subs_dir = dir.join("Subs");
        fs::create_dir_all(subs_dir.join("Movie.2024")).unwrap();
        fs::write(subs_dir.join("Persian.srt"), b"").unwrap();
        fs::write(subs_dir.join("Movie.2024").join("2_Arabic.srt"), b"").unwrap();

        let found = discover_external_subtitles(&video);
        let titles: Vec<&str> = found.iter().map(|s| s.title.as_str()).collect();

        assert_eq!(found[0].title, "Movie.2024.srt");
        assert!(found[0].is_exact_match);
        assert!(titles.contains(&"Movie.2024.fa.srt"));
        assert!(titles.contains(&"Movie.2024.per.ass"));
        assert!(titles.contains(&"Movie.2024.eng.vtt"));
        assert!(titles.contains(&"Persian.srt"));
        assert!(titles.contains(&"2_Arabic.srt"));
        assert!(!titles.contains(&"OtherMovie.fa.srt"));

        let fa = found.iter().find(|s| s.title == "Movie.2024.per.ass").unwrap();
        assert_eq!(fa.language.as_deref(), Some("fa"));
        let en = found.iter().find(|s| s.title == "Movie.2024.eng.vtt").unwrap();
        assert_eq!(en.language.as_deref(), Some("en"));
        let ar = found.iter().find(|s| s.title == "2_Arabic.srt").unwrap();
        assert_eq!(ar.language.as_deref(), Some("ar"));

        let _ = fs::remove_dir_all(&dir);
    }
}
