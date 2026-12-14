//! Pure-Rust audio metadata & embedded cover-art reader (MP3, M4A/M4B, FLAC, OGG, Opus, WMA, WAV, AIFF)
//! plus Iranian Windows-1256 mojibake recovery and cover palette extraction.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::core::music::TrackInfo;
use crate::core::paths::display_title;
use crate::core::subtitles::{
    decode_cp1252, decode_cp1256, looks_like_cp1256, persianize_letters, CP1252_80_9F,
};

const MAX_TAG_BLOCK_BYTES: usize = 32 * 1024 * 1024;
const MAX_COVER_BYTES: usize = 24 * 1024 * 1024;

#[derive(Debug, Clone, Default)]
pub struct ParsedAudioMeta {
    pub track: TrackInfo,
    pub cover: Option<Vec<u8>>,
}

/// Fast fallback `TrackInfo` derived only from the file name (no disk I/O).
/// Splits `"Artist - Title"` when present, else uses the file stem as `title`.
pub fn fallback_track_info(path: &Path) -> TrackInfo {
    let mut track = TrackInfo::default();
    apply_filename_fallback(path, &mut track);
    track
}

/// Read only `TrackInfo` (skips cover art bytes so playlist scanning of thousands of files stays fast).
pub fn read_track_info(path: &Path) -> TrackInfo {
    read_audio_meta(path, false).track
}

/// Read `TrackInfo` and optionally the embedded cover image bytes from `path`.
pub fn read_audio_meta(path: &Path, want_cover: bool) -> ParsedAudioMeta {
    let mut out = ParsedAudioMeta::default();
    if let Ok(mut f) = File::open(path) {
        let file_len = f.metadata().map(|m| m.len()).unwrap_or(0);
        if file_len >= 12 {
            let mut head = [0u8; 16];
            if f.read_exact(&mut head).is_ok() {
                let _ = f.seek(SeekFrom::Start(0));
                if &head[..4] == b"fLaC" {
                    parse_flac(&mut f, file_len, want_cover, &mut out);
                } else if &head[..4] == b"OggS" {
                    parse_ogg(&mut f, file_len, want_cover, &mut out);
                } else if &head[..4] == b"RIFF" && &head[8..12] == b"WAVE" {
                    parse_wav(&mut f, file_len, want_cover, &mut out);
                } else if &head[..4] == b"FORM" && (&head[8..12] == b"AIFF" || &head[8..12] == b"AIFC")
                {
                    parse_aiff(&mut f, file_len, want_cover, &mut out);
                } else if &head[4..8] == b"ftyp" {
                    parse_mp4(&mut f, file_len, want_cover, &mut out);
                } else if head == ASF_HEADER_GUID {
                    parse_asf(&mut f, file_len, want_cover, &mut out);
                } else if &head[..3] == b"ID3" || looks_like_mp3_ext(path) || has_mpeg_sync(&head) {
                    parse_mp3(&mut f, file_len, want_cover, &mut out);
                }
            }
        }
    }

    clean_track_strings(&mut out.track);
    apply_filename_fallback(path, &mut out.track);
    if out.cover.as_ref().is_some_and(|c| c.len() < 16 || c.len() > MAX_COVER_BYTES) {
        out.cover = None;
    }
    out
}

fn looks_like_mp3_ext(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("mp3") || e.eq_ignore_ascii_case("mp2"))
}

fn has_mpeg_sync(head: &[u8]) -> bool {
    head.len() >= 2 && head[0] == 0xFF && (head[1] & 0xE0) == 0xE0
}

fn clean_track_strings(t: &mut TrackInfo) {
    t.title = sanitize_tag_text(&t.title);
    t.artist = sanitize_tag_text(&t.artist);
    t.album = sanitize_tag_text(&t.album);
    if let Some(d) = t.duration {
        if !d.is_finite() || d <= 0.0 || d > 7.0 * 86400.0 {
            t.duration = None;
        }
    }
}

/// `"01 Artist - Title"`, `"12. Title"` and `"3 - Title"` without their number; `"99 Luftballons"` stays.
fn strip_track_number(stem: &str) -> &str {
    let digits = stem.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || digits > 3 {
        return stem;
    }
    let after = &stem[digits..];
    let rest = after.trim_start_matches([' ', '.', '-', '_', ')']);
    let marked = after[..after.len() - rest.len()].bytes().any(|b| b != b' ') || (stem.starts_with('0') && rest.len() < after.len());
    if marked && rest.chars().next().is_some_and(char::is_alphabetic) {
        rest
    } else {
        stem
    }
}

fn apply_filename_fallback(path: &Path, t: &mut TrackInfo) {
    if !t.title.is_empty() {
        return;
    }
    let name = display_title(path);
    let stem = strip_track_number(&name).to_string();
    if t.artist.is_empty() {
        if let Some((left, right)) = stem.split_once(" - ") {
            let a = left.trim();
            let ti = right.trim();
            if !a.is_empty() && !ti.is_empty() {
                t.artist = a.to_string();
                t.title = ti.to_string();
                return;
            }
        }
    }
    t.title = stem;
}

// ---------------------------------------------------------------------------
// Text decoding & Iranian Windows-1256 mojibake recovery
// ---------------------------------------------------------------------------

/// Decode raw 8-bit tag bytes labelled ISO-8859-1 / Latin-1, detecting Iranian Windows-1256.
pub fn decode_latin1_or_cp1256(raw: &[u8]) -> String {
    let trimmed = trim_nul_bytes(raw);
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.iter().all(|&b| b < 0x80) {
        return String::from_utf8_lossy(trimmed).into_owned();
    }
    if looks_like_cp1256(trimmed) {
        return persianize_letters(&decode_cp1256(trimmed));
    }
    decode_cp1252(trimmed)
}

/// Fix UTF-8/UTF-16 strings that were already corrupted by a tagger storing CP1256 bytes as Latin-1/CP1252
/// (e.g. `"ÔÇÏãåÑ"` -> `"شادمهر"`), while preserving genuine Western Latin names (`"Björk"`, `"Céline Dion"`, `"Motörhead"`).
pub fn fix_cp1256_mojibake(s: &str) -> String {
    if s.is_ascii() {
        return s.to_string();
    }
    let mut bytes = Vec::with_capacity(s.len());
    let mut non_ascii = 0usize;
    for ch in s.chars() {
        let cp = ch as u32;
        if cp < 0x80 {
            bytes.push(cp as u8);
        } else if cp <= 0xFF {
            non_ascii += 1;
            bytes.push(cp as u8);
        } else if let Some(pos) = CP1252_80_9F.iter().position(|&c| c == ch) {
            non_ascii += 1;
            bytes.push(0x80 + pos as u8);
        } else {
            // Contains genuine Unicode outside Latin-1/CP1252 (real Persian, CJK, Cyrillic, etc.).
            return s.to_string();
        }
    }
    if non_ascii >= 2 && looks_like_cp1256(&bytes) {
        persianize_letters(&decode_cp1256(&bytes))
    } else {
        s.to_string()
    }
}

fn sanitize_tag_text(s: &str) -> String {
    let stripped = s.replace('\0', "");
    let trimmed = stripped.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    fix_cp1256_mojibake(trimmed).trim().to_string()
}

fn trim_nul_bytes(mut b: &[u8]) -> &[u8] {
    while let Some(&last) = b.last() {
        if last == 0 {
            b = &b[..b.len() - 1];
        } else {
            break;
        }
    }
    b
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> String {
    let units = bytes.chunks_exact(2).map(|c| {
        if little_endian {
            u16::from_le_bytes([c[0], c[1]])
        } else {
            u16::from_be_bytes([c[0], c[1]])
        }
    });
    let mut s = String::new();
    for ch in char::decode_utf16(units) {
        let c = ch.unwrap_or('\u{FFFD}');
        if c == '\0' {
            break;
        }
        s.push(c);
    }
    s
}

// ---------------------------------------------------------------------------
// MP3 (ID3v2.2 / 2.3 / 2.4 + ID3v1 + MPEG/Xing/VBRI duration)
// ---------------------------------------------------------------------------

fn parse_mp3(f: &mut File, file_len: u64, want_cover: bool, out: &mut ParsedAudioMeta) {
    let mut audio_start = 0u64;
    let mut header = [0u8; 10];
    if f.read_exact(&mut header).is_ok() && &header[..3] == b"ID3" {
        let ver = header[3];
        let flags = header[5];
        let tag_size = read_synchsafe(&header[6..10]) as usize;
        let footer = if (flags & 0x10) != 0 { 10 } else { 0 };
        audio_start = (10 + tag_size + footer) as u64;

        let read_cap = if want_cover { MAX_TAG_BLOCK_BYTES } else { 512 * 1024 };
        if tag_size > 0 && tag_size <= read_cap {
            let mut body = vec![0u8; tag_size];
            if f.read_exact(&mut body).is_ok() {
                parse_id3v2_body(ver, flags, &body, want_cover, out);
            }
        } else if tag_size > read_cap && !want_cover {
            // Large embedded cover in ID3v2 while scanning playlist tags: read first 64 KB for text frames.
            let mut body = vec![0u8; 64 * 1024];
            if let Ok(n) = f.read(&mut body) {
                body.truncate(n);
                parse_id3v2_body(ver, flags, &body, false, out);
            }
        }
    }

    // ID3v1 fallback at tail (128 bytes).
    let mut has_id3v1 = false;
    if file_len >= 128 && f.seek(SeekFrom::End(-128)).is_ok() {
        let mut tail = [0u8; 128];
        if f.read_exact(&mut tail).is_ok() && &tail[..3] == b"TAG" {
            has_id3v1 = true;
            if out.track.title.is_empty() {
                out.track.title = decode_latin1_or_cp1256(&tail[3..33]);
            }
            if out.track.artist.is_empty() {
                out.track.artist = decode_latin1_or_cp1256(&tail[33..63]);
            }
            if out.track.album.is_empty() {
                out.track.album = decode_latin1_or_cp1256(&tail[63..93]);
            }
        }
    }

    // MPEG frame / Xing / VBRI duration.
    let audio_end = file_len.saturating_sub(if has_id3v1 { 128 } else { 0 });
    if audio_start < audio_end {
        if let Some(dur) = parse_mpeg_duration(f, audio_start, audio_end) {
            out.track.duration = Some(dur);
        }
    }
}

fn parse_id3v2_body(
    ver: u8,
    flags: u8,
    raw_body: &[u8],
    want_cover: bool,
    out: &mut ParsedAudioMeta,
) {
    let global_unsync = (flags & 0x80) != 0 && ver < 4;
    let body_cow: std::borrow::Cow<[u8]> = if global_unsync {
        std::borrow::Cow::Owned(undo_unsync(raw_body))
    } else {
        std::borrow::Cow::Borrowed(raw_body)
    };
    let body = body_cow.as_ref();
    let mut pos = 0usize;

    // Extended header (v2.3 / v2.4).
    if (flags & 0x40) != 0 && pos + 4 <= body.len() {
        let ext_len = if ver >= 4 {
            read_synchsafe(&body[pos..pos + 4]) as usize
        } else {
            u32::from_be_bytes([body[pos], body[pos + 1], body[pos + 2], body[pos + 3]]) as usize
                + 4
        };
        pos = pos.saturating_add(ext_len);
    }

    let mut album_artist = String::new();
    let mut cover_rank = 0u8; // 2 = front cover, 1 = other picture

    if ver == 2 {
        while pos + 6 <= body.len() {
            let id = &body[pos..pos + 3];
            if id[0] == 0 {
                break;
            }
            let size = ((body[pos + 3] as usize) << 16)
                | ((body[pos + 4] as usize) << 8)
                | (body[pos + 5] as usize);
            pos += 6;
            if size == 0 || pos + size > body.len() {
                break;
            }
            let payload = &body[pos..pos + size];
            pos += size;
            match id {
                b"TT2" if out.track.title.is_empty() => out.track.title = decode_id3_text(payload),
                b"TP1" if out.track.artist.is_empty() => out.track.artist = decode_id3_text(payload),
                b"TP2" if album_artist.is_empty() => album_artist = decode_id3_text(payload),
                b"TAL" if out.track.album.is_empty() => out.track.album = decode_id3_text(payload),
                b"PIC" if want_cover => {
                    if let Some((pic_type, img)) = parse_id3v22_pic(payload) {
                        let rank = if pic_type == 3 { 2 } else { 1 };
                        if rank > cover_rank && img.len() <= MAX_COVER_BYTES {
                            out.cover = Some(img.to_vec());
                            cover_rank = rank;
                        }
                    }
                }
                _ => {}
            }
        }
    } else {
        while pos + 10 <= body.len() {
            let id = &body[pos..pos + 4];
            if id[0] == 0 {
                break;
            }
            let size = if ver >= 4 {
                read_synchsafe(&body[pos + 4..pos + 8]) as usize
            } else {
                u32::from_be_bytes([body[pos + 4], body[pos + 5], body[pos + 6], body[pos + 7]])
                    as usize
            };
            let f_flags = u16::from_be_bytes([body[pos + 8], body[pos + 9]]);
            pos += 10;
            if size == 0 || pos + size > body.len() {
                break;
            }
            let raw_payload = &body[pos..pos + size];
            pos += size;

            let frame_unsync = ver >= 4 && ((f_flags & 0x0002) != 0 || (flags & 0x80) != 0);
            let has_data_len = ver >= 4 && (f_flags & 0x0001) != 0;
            let payload_slice = if has_data_len && raw_payload.len() >= 4 {
                &raw_payload[4..]
            } else {
                raw_payload
            };
            let payload_cow: std::borrow::Cow<[u8]> = if frame_unsync {
                std::borrow::Cow::Owned(undo_unsync(payload_slice))
            } else {
                std::borrow::Cow::Borrowed(payload_slice)
            };
            let payload = payload_cow.as_ref();

            match id {
                b"TIT2" if out.track.title.is_empty() => out.track.title = decode_id3_text(payload),
                b"TPE1" if out.track.artist.is_empty() => out.track.artist = decode_id3_text(payload),
                b"TPE2" if album_artist.is_empty() => album_artist = decode_id3_text(payload),
                b"TALB" if out.track.album.is_empty() => out.track.album = decode_id3_text(payload),
                b"TLEN" if out.track.duration.is_none() => {
                    if let Ok(ms) = decode_id3_text(payload).trim().parse::<f64>() {
                        if ms > 0.0 {
                            out.track.duration = Some(ms / 1000.0);
                        }
                    }
                }
                b"APIC" if want_cover => {
                    if let Some((pic_type, img)) = parse_id3_apic(payload) {
                        let rank = if pic_type == 3 { 2 } else { 1 };
                        if rank > cover_rank && img.len() <= MAX_COVER_BYTES {
                            out.cover = Some(img.to_vec());
                            cover_rank = rank;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    if out.track.artist.is_empty() && !album_artist.is_empty() {
        out.track.artist = album_artist;
    }
}

fn read_synchsafe(b: &[u8]) -> u32 {
    ((b[0] as u32 & 0x7F) << 21)
        | ((b[1] as u32 & 0x7F) << 14)
        | ((b[2] as u32 & 0x7F) << 7)
        | (b[3] as u32 & 0x7F)
}

fn undo_unsync(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        out.push(bytes[i]);
        if bytes[i] == 0xFF && bytes.get(i + 1) == Some(&0x00) {
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

fn decode_id3_text(payload: &[u8]) -> String {
    if payload.is_empty() {
        return String::new();
    }
    let enc = payload[0];
    let data = &payload[1..];
    match enc {
        0 => decode_latin1_or_cp1256(data),
        1 => {
            if data.starts_with(&[0xFF, 0xFE]) {
                decode_utf16(&data[2..], true)
            } else if data.starts_with(&[0xFE, 0xFF]) {
                decode_utf16(&data[2..], false)
            } else {
                decode_utf16(data, true)
            }
        }
        2 => decode_utf16(data, false),
        3 => String::from_utf8_lossy(trim_nul_bytes(data)).into_owned(),
        _ => decode_latin1_or_cp1256(data),
    }
}

fn parse_id3_apic(payload: &[u8]) -> Option<(u8, &[u8])> {
    if payload.len() < 4 {
        return None;
    }
    let enc = payload[0];
    let rest = &payload[1..];
    let mime_end = rest.iter().position(|&b| b == 0)?;
    let after_mime = rest.get(mime_end + 1..)?;
    let pic_type = *after_mime.first()?;
    let desc = &after_mime[1..];
    let img = skip_id3_terminated_string(desc, enc)?;
    if img.len() >= 16 { Some((pic_type, img)) } else { None }
}

fn parse_id3v22_pic(payload: &[u8]) -> Option<(u8, &[u8])> {
    if payload.len() < 6 {
        return None;
    }
    let enc = payload[0];
    let pic_type = payload[4];
    let img = skip_id3_terminated_string(&payload[5..], enc)?;
    if img.len() >= 16 { Some((pic_type, img)) } else { None }
}

fn skip_id3_terminated_string(data: &[u8], enc: u8) -> Option<&[u8]> {
    if enc == 1 || enc == 2 {
        let mut i = 0;
        while i + 1 < data.len() {
            if data[i] == 0 && data[i + 1] == 0 {
                return Some(&data[i + 2..]);
            }
            i += 2;
        }
        None
    } else {
        let end = data.iter().position(|&b| b == 0)?;
        Some(&data[end + 1..])
    }
}

fn parse_mpeg_duration(f: &mut File, audio_start: u64, audio_end: u64) -> Option<f64> {
    f.seek(SeekFrom::Start(audio_start)).ok()?;
    let mut buf = vec![0u8; 32 * 1024];
    let n = f.read(&mut buf).ok()?;
    buf.truncate(n);

    for i in 0..buf.len().saturating_sub(4) {
        if buf[i] != 0xFF || (buf[i + 1] & 0xE0) != 0xE0 {
            continue;
        }
        let h = &buf[i..i + 4];
        let ver_bits = (h[1] >> 3) & 0x03;
        let layer_bits = (h[1] >> 1) & 0x03;
        let br_idx = (h[2] >> 4) as usize;
        let sr_idx = ((h[2] >> 2) & 0x03) as usize;
        let ch_mode = (h[3] >> 6) & 0x03;
        if ver_bits == 1 || layer_bits == 0 || br_idx == 0 || br_idx == 15 || sr_idx == 3 {
            continue;
        }
        let sample_rate: u32 = match (ver_bits, sr_idx) {
            (3, 0) => 44100,
            (3, 1) => 48000,
            (3, 2) => 32000,
            (2, 0) => 22050,
            (2, 1) => 24000,
            (2, 2) => 16000,
            (0, 0) => 11025,
            (0, 1) => 12000,
            (0, 2) => 8000,
            _ => continue,
        };
        let bitrate_kbps: u32 = match (ver_bits == 3, layer_bits) {
            // MPEG 1 Layer III
            (true, 1) => [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320][br_idx],
            // MPEG 1 Layer II
            (true, 2) => [0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384][br_idx],
            // MPEG 1 Layer I
            (true, 3) => [0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448][br_idx],
            // MPEG 2 / 2.5 Layer II & III
            (false, 1 | 2) => [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160][br_idx],
            // MPEG 2 / 2.5 Layer I
            (false, 3) => [0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256][br_idx],
            _ => continue,
        };
        let samples_per_frame: u32 = match (ver_bits == 3, layer_bits) {
            (_, 3) => 384,
            (true, 1 | 2) => 1152,
            (false, 2) => 1152,
            (false, 1) => 576,
            _ => continue,
        };

        // Check Xing / Info VBR header.
        let side_info = match (ver_bits == 3, ch_mode == 3) {
            (true, false) => 32,
            (true, true) => 17,
            (false, false) => 17,
            (false, true) => 9,
        };
        let xing_off = i + 4 + side_info;
        if xing_off + 12 <= buf.len()
            && (&buf[xing_off..xing_off + 4] == b"Xing" || &buf[xing_off..xing_off + 4] == b"Info")
        {
            let xflags = u32::from_be_bytes([
                buf[xing_off + 4],
                buf[xing_off + 5],
                buf[xing_off + 6],
                buf[xing_off + 7],
            ]);
            if (xflags & 0x01) != 0 {
                let frames = u32::from_be_bytes([
                    buf[xing_off + 8],
                    buf[xing_off + 9],
                    buf[xing_off + 10],
                    buf[xing_off + 11],
                ]);
                if frames > 0 {
                    return Some((frames as f64 * samples_per_frame as f64) / sample_rate as f64);
                }
            }
        }

        // Check VBRI header.
        let vbri_off = i + 36;
        if vbri_off + 18 <= buf.len() && &buf[vbri_off..vbri_off + 4] == b"VBRI" {
            let frames = u32::from_be_bytes([
                buf[vbri_off + 14],
                buf[vbri_off + 15],
                buf[vbri_off + 16],
                buf[vbri_off + 17],
            ]);
            if frames > 0 {
                return Some((frames as f64 * samples_per_frame as f64) / sample_rate as f64);
            }
        }

        // CBR estimate from remaining audio bytes.
        let audio_bytes = audio_end.saturating_sub(audio_start + i as u64);
        if bitrate_kbps > 0 && audio_bytes > 0 {
            return Some((audio_bytes as f64 * 8.0) / (bitrate_kbps as f64 * 1000.0));
        }
    }
    None
}

// ---------------------------------------------------------------------------
// FLAC
// ---------------------------------------------------------------------------

fn parse_flac(f: &mut File, _file_len: u64, want_cover: bool, out: &mut ParsedAudioMeta) {
    if f.seek(SeekFrom::Start(4)).is_err() {
        return;
    }
    let mut cover_rank = 0u8;
    for _ in 0..64 {
        let mut hdr = [0u8; 4];
        if f.read_exact(&mut hdr).is_err() {
            break;
        }
        let is_last = (hdr[0] & 0x80) != 0;
        let btype = hdr[0] & 0x7F;
        let len = ((hdr[1] as usize) << 16) | ((hdr[2] as usize) << 8) | (hdr[3] as usize);

        match btype {
            0 if len >= 18 => {
                let mut buf = [0u8; 18];
                if f.read_exact(&mut buf).is_ok() {
                    let sr = ((buf[10] as u32) << 12)
                        | ((buf[11] as u32) << 4)
                        | ((buf[12] as u32) >> 4);
                    let samples = (((buf[13] & 0x0F) as u64) << 32)
                        | ((buf[14] as u64) << 24)
                        | ((buf[15] as u64) << 16)
                        | ((buf[16] as u64) << 8)
                        | (buf[17] as u64);
                    if sr > 0 && samples > 0 {
                        out.track.duration = Some(samples as f64 / sr as f64);
                    }
                    if len > 18 && f.seek(SeekFrom::Current((len - 18) as i64)).is_err() {
                        break;
                    }
                } else {
                    break;
                }
            }
            4 if len <= MAX_TAG_BLOCK_BYTES => {
                let mut buf = vec![0u8; len];
                if f.read_exact(&mut buf).is_ok() {
                    parse_vorbis_comments(&buf, want_cover, &mut cover_rank, out);
                } else {
                    break;
                }
            }
            6 if want_cover && len <= MAX_COVER_BYTES + 4096 => {
                let mut buf = vec![0u8; len];
                if f.read_exact(&mut buf).is_ok() {
                    if let Some((pic_type, img)) = parse_flac_picture_block(&buf) {
                        let rank = if pic_type == 3 { 2 } else { 1 };
                        if rank > cover_rank && img.len() <= MAX_COVER_BYTES {
                            out.cover = Some(img.to_vec());
                            cover_rank = rank;
                        }
                    }
                } else {
                    break;
                }
            }
            _ => {
                if f.seek(SeekFrom::Current(len as i64)).is_err() {
                    break;
                }
            }
        }
        if is_last {
            break;
        }
    }
}

fn parse_vorbis_comments(
    buf: &[u8],
    want_cover: bool,
    cover_rank: &mut u8,
    out: &mut ParsedAudioMeta,
) {
    if buf.len() < 8 {
        return;
    }
    let vendor_len = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    let mut pos = 4usize.saturating_add(vendor_len);
    if pos + 4 > buf.len() {
        return;
    }
    let count = u32::from_le_bytes([buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]]) as usize;
    pos += 4;

    let mut album_artist = String::new();
    for _ in 0..count.min(256) {
        if pos + 4 > buf.len() {
            break;
        }
        let clen = u32::from_le_bytes([buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]]) as usize;
        pos += 4;
        if pos + clen > buf.len() {
            break;
        }
        let entry = &buf[pos..pos + clen];
        pos += clen;
        if let Some(eq) = entry.iter().position(|&b| b == b'=') {
            let key = &entry[..eq];
            let val = &entry[eq + 1..];
            if key.eq_ignore_ascii_case(b"TITLE") && out.track.title.is_empty() {
                out.track.title = String::from_utf8_lossy(val).into_owned();
            } else if key.eq_ignore_ascii_case(b"ARTIST") && out.track.artist.is_empty() {
                out.track.artist = String::from_utf8_lossy(val).into_owned();
            } else if key.eq_ignore_ascii_case(b"ALBUMARTIST") && album_artist.is_empty() {
                album_artist = String::from_utf8_lossy(val).into_owned();
            } else if key.eq_ignore_ascii_case(b"ALBUM") && out.track.album.is_empty() {
                out.track.album = String::from_utf8_lossy(val).into_owned();
            } else if want_cover && key.eq_ignore_ascii_case(b"METADATA_BLOCK_PICTURE") {
                if let Some(decoded) = decode_base64(val) {
                    if let Some((pic_type, img)) = parse_flac_picture_block(&decoded) {
                        let rank = if pic_type == 3 { 2 } else { 1 };
                        if rank > *cover_rank && img.len() <= MAX_COVER_BYTES {
                            out.cover = Some(img.to_vec());
                            *cover_rank = rank;
                        }
                    }
                }
            }
        }
    }
    if out.track.artist.is_empty() && !album_artist.is_empty() {
        out.track.artist = album_artist;
    }
}

fn parse_flac_picture_block(buf: &[u8]) -> Option<(u32, &[u8])> {
    if buf.len() < 32 {
        return None;
    }
    let pic_type = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]);
    let mime_len = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]) as usize;
    let mut pos = 8usize.checked_add(mime_len)?;
    if pos + 4 > buf.len() {
        return None;
    }
    let desc_len = u32::from_be_bytes([buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]]) as usize;
    pos = pos.checked_add(4 + desc_len + 16)?;
    if pos + 4 > buf.len() {
        return None;
    }
    let data_len = u32::from_be_bytes([buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]]) as usize;
    pos += 4;
    let img = buf.get(pos..pos.checked_add(data_len)?)?;
    if img.len() >= 16 { Some((pic_type, img)) } else { None }
}

// ---------------------------------------------------------------------------
// OGG (Vorbis & Opus)
// ---------------------------------------------------------------------------

fn parse_ogg(f: &mut File, file_len: u64, want_cover: bool, out: &mut ParsedAudioMeta) {
    let cap = if want_cover {
        (file_len as usize).min(4 * 1024 * 1024)
    } else {
        (file_len as usize).min(96 * 1024)
    };
    let mut head = vec![0u8; cap];
    let Ok(n) = f.read(&mut head) else { return };
    head.truncate(n);

    // Reassemble the first two logical packets from OggS pages.
    let mut packets: Vec<Vec<u8>> = Vec::new();
    let mut current: Vec<u8> = Vec::new();
    let mut pos = 0usize;
    while pos + 27 <= head.len() && packets.len() < 2 {
        if &head[pos..pos + 4] != b"OggS" {
            break;
        }
        let seg_count = head[pos + 26] as usize;
        let seg_start = pos + 27;
        let data_start = seg_start + seg_count;
        if data_start > head.len() {
            break;
        }
        let mut cursor = data_start;
        for &seg in &head[seg_start..data_start] {
            let s = seg as usize;
            if cursor + s > head.len() {
                cursor = head.len();
                break;
            }
            current.extend_from_slice(&head[cursor..cursor + s]);
            cursor += s;
            if seg < 255 {
                packets.push(std::mem::take(&mut current));
                if packets.len() >= 2 {
                    break;
                }
            }
        }
        pos = cursor;
    }

    let mut sample_rate = 0u32;
    let mut pre_skip = 0u64;
    if let Some(p0) = packets.first() {
        if p0.len() >= 16 && &p0[..7] == b"\x01vorbis" {
            sample_rate = u32::from_le_bytes([p0[12], p0[13], p0[14], p0[15]]);
        } else if p0.len() >= 12 && &p0[..8] == b"OpusHead" {
            sample_rate = 48_000;
            pre_skip = u16::from_le_bytes([p0[10], p0[11]]) as u64;
        }
    }
    if let Some(p1) = packets.get(1) {
        let mut cover_rank = 0u8;
        if p1.len() > 7 && &p1[..7] == b"\x03vorbis" {
            parse_vorbis_comments(&p1[7..], want_cover, &mut cover_rank, out);
        } else if p1.len() > 8 && &p1[..8] == b"OpusTags" {
            parse_vorbis_comments(&p1[8..], want_cover, &mut cover_rank, out);
        }
    }

    // Duration from the last OggS page granule position in the final 64 KB.
    if sample_rate > 0 {
        let tail_len = file_len.min(65536) as usize;
        if f.seek(SeekFrom::End(-(tail_len as i64))).is_ok() {
            let mut tail = vec![0u8; tail_len];
            if let Ok(rn) = f.read(&mut tail) {
                tail.truncate(rn);
                let mut last_granule = 0u64;
                let mut i = tail.len().saturating_sub(14);
                loop {
                    if &tail[i..i + 4] == b"OggS" {
                        let g = u64::from_le_bytes([
                            tail[i + 6],
                            tail[i + 7],
                            tail[i + 8],
                            tail[i + 9],
                            tail[i + 10],
                            tail[i + 11],
                            tail[i + 12],
                            tail[i + 13],
                        ]);
                        if g != u64::MAX && g > pre_skip {
                            last_granule = g;
                            break;
                        }
                    }
                    if i == 0 {
                        break;
                    }
                    i -= 1;
                }
                if last_granule > pre_skip {
                    out.track.duration = Some((last_granule - pre_skip) as f64 / sample_rate as f64);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// M4A / M4B / MP4
// ---------------------------------------------------------------------------

fn parse_mp4(f: &mut File, file_len: u64, want_cover: bool, out: &mut ParsedAudioMeta) {
    let mut album_artist = String::new();
    walk_mp4_boxes(f, 0, file_len, 0, want_cover, &mut album_artist, out);
    if out.track.artist.is_empty() && !album_artist.is_empty() {
        out.track.artist = album_artist;
    }
}

fn walk_mp4_boxes(
    f: &mut File,
    mut pos: u64,
    end: u64,
    depth: u8,
    want_cover: bool,
    album_artist: &mut String,
    out: &mut ParsedAudioMeta,
) {
    if depth > 8 {
        return;
    }
    while pos + 8 <= end {
        if f.seek(SeekFrom::Start(pos)).is_err() {
            return;
        }
        let mut hdr = [0u8; 8];
        if f.read_exact(&mut hdr).is_err() {
            return;
        }
        let size32 = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
        let kind = [hdr[4], hdr[5], hdr[6], hdr[7]];
        let (box_size, header_len) = if size32 == 1 {
            let mut ext = [0u8; 8];
            if f.read_exact(&mut ext).is_err() {
                return;
            }
            (u64::from_be_bytes(ext), 16u64)
        } else if size32 == 0 {
            (end - pos, 8u64)
        } else {
            (size32, 8u64)
        };
        if box_size < header_len || pos + box_size > end {
            return;
        }
        let body_start = pos + header_len;
        let body_end = pos + box_size;

        match &kind {
            b"moov" | b"udta" | b"ilst" => {
                walk_mp4_boxes(f, body_start, body_end, depth + 1, want_cover, album_artist, out);
            }
            b"meta" if body_start + 4 <= body_end => {
                walk_mp4_boxes(f, body_start + 4, body_end, depth + 1, want_cover, album_artist, out);
            }
            b"mvhd" => {
                let len = (body_end - body_start).min(36) as usize;
                let mut buf = vec![0u8; len];
                if f.read_exact(&mut buf).is_ok() && buf.len() >= 20 {
                    let ver = buf[0];
                    if ver == 0 && buf.len() >= 20 {
                        let ts = u32::from_be_bytes([buf[12], buf[13], buf[14], buf[15]]);
                        let dur = u32::from_be_bytes([buf[16], buf[17], buf[18], buf[19]]);
                        if ts > 0 && dur > 0 {
                            out.track.duration = Some(dur as f64 / ts as f64);
                        }
                    } else if ver == 1 && buf.len() >= 32 {
                        let ts = u32::from_be_bytes([buf[20], buf[21], buf[22], buf[23]]);
                        let dur = u64::from_be_bytes([
                            buf[24], buf[25], buf[26], buf[27], buf[28], buf[29], buf[30], buf[31],
                        ]);
                        if ts > 0 && dur > 0 {
                            out.track.duration = Some(dur as f64 / ts as f64);
                        }
                    }
                }
            }
            b"\xA9nam" | b"\xA9ART" | b"aART" | b"\xA9alb" => {
                if let Some(data) = read_mp4_data_atom(f, body_start, body_end, 64 * 1024) {
                    let text = String::from_utf8_lossy(&data).into_owned();
                    match &kind {
                        b"\xA9nam" if out.track.title.is_empty() => out.track.title = text,
                        b"\xA9ART" if out.track.artist.is_empty() => out.track.artist = text,
                        b"aART" if album_artist.is_empty() => *album_artist = text,
                        b"\xA9alb" if out.track.album.is_empty() => out.track.album = text,
                        _ => {}
                    }
                }
            }
            b"covr" if want_cover && out.cover.is_none() => {
                if let Some(img) = read_mp4_data_atom(f, body_start, body_end, MAX_COVER_BYTES) {
                    if img.len() >= 16 {
                        out.cover = Some(img);
                    }
                }
            }
            _ => {}
        }
        pos = body_end;
    }
}

fn read_mp4_data_atom(f: &mut File, mut pos: u64, end: u64, max_len: usize) -> Option<Vec<u8>> {
    while pos + 8 <= end {
        f.seek(SeekFrom::Start(pos)).ok()?;
        let mut hdr = [0u8; 8];
        f.read_exact(&mut hdr).ok()?;
        let size = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
        if size < 8 || pos + size > end {
            return None;
        }
        if &hdr[4..8] == b"data" && size > 16 {
            let payload_len = (size - 16) as usize;
            if payload_len > max_len {
                return None;
            }
            f.seek(SeekFrom::Start(pos + 16)).ok()?;
            let mut buf = vec![0u8; payload_len];
            f.read_exact(&mut buf).ok()?;
            return Some(buf);
        }
        pos += size;
    }
    None
}

// ---------------------------------------------------------------------------
// WMA / ASF
// ---------------------------------------------------------------------------

const ASF_HEADER_GUID: [u8; 16] = [
    0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, 0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE, 0x6C,
];
const ASF_FILE_PROPS_GUID: [u8; 16] = [
    0xA1, 0xDC, 0xAB, 0x8C, 0x47, 0xA9, 0xCF, 0x11, 0x8E, 0xE4, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65,
];
const ASF_CONTENT_DESC_GUID: [u8; 16] = [
    0x33, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, 0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE, 0x6C,
];
const ASF_EXT_CONTENT_GUID: [u8; 16] = [
    0x40, 0xA4, 0xD0, 0xD2, 0x07, 0xE3, 0xD2, 0x11, 0x97, 0xF0, 0x00, 0xA0, 0xC9, 0x5E, 0xA8, 0x50,
];
const ASF_HEADER_EXT_GUID: [u8; 16] = [
    0xB5, 0x03, 0xBF, 0x5F, 0x2E, 0xA9, 0xCF, 0x11, 0x8E, 0xE3, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65,
];
const ASF_META_LIB_GUID: [u8; 16] = [
    0x94, 0x1C, 0x23, 0x44, 0x98, 0x94, 0xD1, 0x49, 0xA1, 0x41, 0x1D, 0x13, 0x4E, 0x45, 0x70, 0x54,
];

fn parse_asf(f: &mut File, file_len: u64, want_cover: bool, out: &mut ParsedAudioMeta) {
    let mut top = [0u8; 30];
    if f.read_exact(&mut top).is_err() {
        return;
    }
    let header_size = u64::from_le_bytes(top[16..24].try_into().unwrap()).min(file_len);
    let mut pos = 30u64;
    let mut album_artist = String::new();

    while pos + 24 <= header_size {
        if f.seek(SeekFrom::Start(pos)).is_err() {
            break;
        }
        let mut obj = [0u8; 24];
        if f.read_exact(&mut obj).is_err() {
            break;
        }
        let guid: [u8; 16] = obj[..16].try_into().unwrap();
        let size = u64::from_le_bytes(obj[16..24].try_into().unwrap());
        if size < 24 || pos + size > header_size {
            break;
        }
        let body_len = (size - 24) as usize;

        if guid == ASF_FILE_PROPS_GUID && body_len >= 64 {
            let mut b = [0u8; 64];
            if f.read_exact(&mut b).is_ok() {
                let play_dur = u64::from_le_bytes(b[40..48].try_into().unwrap());
                let preroll = u64::from_le_bytes(b[56..64].try_into().unwrap());
                let secs = (play_dur as f64 / 10_000_000.0) - (preroll as f64 / 1000.0);
                if secs > 0.0 {
                    out.track.duration = Some(secs);
                }
            }
        } else if guid == ASF_CONTENT_DESC_GUID && body_len >= 10 && body_len <= 1024 * 1024 {
            let mut b = vec![0u8; body_len];
            if f.read_exact(&mut b).is_ok() {
                let title_len = u16::from_le_bytes([b[0], b[1]]) as usize;
                let author_len = u16::from_le_bytes([b[2], b[3]]) as usize;
                let mut p = 10usize;
                if p + title_len <= b.len() && out.track.title.is_empty() {
                    out.track.title = decode_utf16(&b[p..p + title_len], true);
                }
                p = p.saturating_add(title_len);
                if p + author_len <= b.len() && out.track.artist.is_empty() {
                    out.track.artist = decode_utf16(&b[p..p + author_len], true);
                }
            }
        } else if guid == ASF_EXT_CONTENT_GUID && body_len <= MAX_TAG_BLOCK_BYTES {
            let mut b = vec![0u8; body_len];
            if f.read_exact(&mut b).is_ok() {
                parse_asf_ext_content(&b, want_cover, &mut album_artist, out);
            }
        } else if guid == ASF_HEADER_EXT_GUID && want_cover && out.cover.is_none() && body_len >= 22 {
            // Look inside Header Extension for Metadata Library WM/Picture.
            let mut ext_hdr = [0u8; 22];
            if f.read_exact(&mut ext_hdr).is_ok() {
                let data_size = u32::from_le_bytes(ext_hdr[18..22].try_into().unwrap()) as u64;
                let ext_end = (pos + 24 + 22 + data_size).min(pos + size);
                parse_asf_header_ext(f, pos + 24 + 22, ext_end, out);
            }
        }
        pos += size;
    }

    if out.track.artist.is_empty() && !album_artist.is_empty() {
        out.track.artist = album_artist;
    }
}

fn parse_asf_ext_content(
    b: &[u8],
    want_cover: bool,
    album_artist: &mut String,
    out: &mut ParsedAudioMeta,
) {
    if b.len() < 2 {
        return;
    }
    let count = u16::from_le_bytes([b[0], b[1]]) as usize;
    let mut p = 2usize;
    for _ in 0..count.min(256) {
        if p + 2 > b.len() {
            break;
        }
        let nlen = u16::from_le_bytes([b[p], b[p + 1]]) as usize;
        p += 2;
        if p + nlen + 4 > b.len() {
            break;
        }
        let name = decode_utf16(&b[p..p + nlen], true);
        p += nlen;
        let vtype = u16::from_le_bytes([b[p], b[p + 1]]);
        let vlen = u16::from_le_bytes([b[p + 2], b[p + 3]]) as usize;
        p += 4;
        if p + vlen > b.len() {
            break;
        }
        let val = &b[p..p + vlen];
        p += vlen;

        if vtype == 0 {
            let s = decode_utf16(val, true);
            if name.eq_ignore_ascii_case("Title") && out.track.title.is_empty() {
                out.track.title = s;
            } else if name.eq_ignore_ascii_case("Author") && out.track.artist.is_empty() {
                out.track.artist = s;
            } else if name.eq_ignore_ascii_case("WM/AlbumArtist") && album_artist.is_empty() {
                *album_artist = s;
            } else if name.eq_ignore_ascii_case("WM/AlbumTitle") && out.track.album.is_empty() {
                out.track.album = s;
            }
        } else if vtype == 1 && want_cover && out.cover.is_none() && name.eq_ignore_ascii_case("WM/Picture") {
            if let Some(img) = parse_wm_picture(val) {
                out.cover = Some(img.to_vec());
            }
        }
    }
}

fn parse_asf_header_ext(f: &mut File, mut pos: u64, end: u64, out: &mut ParsedAudioMeta) {
    while pos + 24 <= end && out.cover.is_none() {
        if f.seek(SeekFrom::Start(pos)).is_err() {
            return;
        }
        let mut obj = [0u8; 24];
        if f.read_exact(&mut obj).is_err() {
            return;
        }
        let guid: [u8; 16] = obj[..16].try_into().unwrap();
        let size = u64::from_le_bytes(obj[16..24].try_into().unwrap());
        if size < 24 || pos + size > end {
            return;
        }
        if guid == ASF_META_LIB_GUID && (size - 24) as usize <= MAX_COVER_BYTES + 65536 {
            let mut b = vec![0u8; (size - 24) as usize];
            if f.read_exact(&mut b).is_ok() && b.len() >= 2 {
                let count = u16::from_le_bytes([b[0], b[1]]) as usize;
                let mut p = 2usize;
                for _ in 0..count.min(256) {
                    if p + 12 > b.len() {
                        break;
                    }
                    let nlen = u16::from_le_bytes([b[p + 4], b[p + 5]]) as usize;
                    let vtype = u16::from_le_bytes([b[p + 6], b[p + 7]]);
                    let vlen = u32::from_le_bytes(b[p + 8..p + 12].try_into().unwrap()) as usize;
                    p += 12;
                    if p + nlen + vlen > b.len() {
                        break;
                    }
                    let name = decode_utf16(&b[p..p + nlen], true);
                    let val = &b[p + nlen..p + nlen + vlen];
                    p += nlen + vlen;
                    if vtype == 1 && name.eq_ignore_ascii_case("WM/Picture") {
                        if let Some(img) = parse_wm_picture(val) {
                            out.cover = Some(img.to_vec());
                            break;
                        }
                    }
                }
            }
        }
        pos += size;
    }
}

fn parse_wm_picture(b: &[u8]) -> Option<&[u8]> {
    if b.len() < 9 {
        return None;
    }
    let data_len = u32::from_le_bytes([b[1], b[2], b[3], b[4]]) as usize;
    let mut p = 5usize;
    // Skip UTF-16LE NUL-terminated MIME and description.
    for _ in 0..2 {
        let mut found = false;
        while p + 1 < b.len() {
            if b[p] == 0 && b[p + 1] == 0 {
                p += 2;
                found = true;
                break;
            }
            p += 2;
        }
        if !found {
            return None;
        }
    }
    let img = b.get(p..p.checked_add(data_len)?)?;
    if img.len() >= 16 && img.len() <= MAX_COVER_BYTES { Some(img) } else { None }
}

// ---------------------------------------------------------------------------
// WAV & AIFF
// ---------------------------------------------------------------------------

fn parse_wav(f: &mut File, file_len: u64, want_cover: bool, out: &mut ParsedAudioMeta) {
    let mut pos = 12u64;
    let mut byte_rate = 0u32;
    let mut data_size = 0u64;

    while pos + 8 <= file_len {
        if f.seek(SeekFrom::Start(pos)).is_err() {
            break;
        }
        let mut hdr = [0u8; 8];
        if f.read_exact(&mut hdr).is_err() {
            break;
        }
        let id = [hdr[0], hdr[1], hdr[2], hdr[3]];
        let size = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as u64;
        let next_pos = pos.saturating_add(8).saturating_add(size + (size & 1));

        if &id == b"fmt " && size >= 12 {
            let mut fmt = [0u8; 16];
            let rlen = (size as usize).min(16);
            if f.read_exact(&mut fmt[..rlen]).is_ok() {
                byte_rate = u32::from_le_bytes([fmt[8], fmt[9], fmt[10], fmt[11]]);
            }
        } else if &id == b"data" {
            data_size = size;
        } else if &id == b"LIST" && size >= 4 && size <= 512 * 1024 {
            let mut buf = vec![0u8; size as usize];
            if f.read_exact(&mut buf).is_ok() && &buf[..4] == b"INFO" {
                let mut p = 4usize;
                while p + 8 <= buf.len() {
                    let sub_id = &buf[p..p + 4];
                    let sub_len = u32::from_le_bytes([buf[p + 4], buf[p + 5], buf[p + 6], buf[p + 7]])
                        as usize;
                    p += 8;
                    if p + sub_len > buf.len() {
                        break;
                    }
                    let val = decode_latin1_or_cp1256(&buf[p..p + sub_len]);
                    match sub_id {
                        b"INAM" if out.track.title.is_empty() => out.track.title = val,
                        b"IART" if out.track.artist.is_empty() => out.track.artist = val,
                        b"IPRD" if out.track.album.is_empty() => out.track.album = val,
                        _ => {}
                    }
                    p += sub_len + (sub_len & 1);
                }
            }
        } else if (&id == b"id3 " || &id == b"ID3 ") && size > 10 && size <= MAX_TAG_BLOCK_BYTES as u64 {
            let mut buf = vec![0u8; size as usize];
            if f.read_exact(&mut buf).is_ok() && buf.len() > 10 && &buf[..3] == b"ID3" {
                parse_id3v2_body(buf[3], buf[5], &buf[10..], want_cover, out);
            }
        }

        if next_pos <= pos {
            break;
        }
        pos = next_pos;
    }

    if byte_rate > 0 && data_size > 0 {
        out.track.duration = Some(data_size as f64 / byte_rate as f64);
    }
}

fn parse_aiff(f: &mut File, file_len: u64, want_cover: bool, out: &mut ParsedAudioMeta) {
    let mut pos = 12u64;
    while pos + 8 <= file_len {
        if f.seek(SeekFrom::Start(pos)).is_err() {
            break;
        }
        let mut hdr = [0u8; 8];
        if f.read_exact(&mut hdr).is_err() {
            break;
        }
        let id = [hdr[0], hdr[1], hdr[2], hdr[3]];
        let size = u32::from_be_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as u64;
        let next_pos = pos.saturating_add(8).saturating_add(size + (size & 1));

        if &id == b"COMM" && size >= 18 {
            let mut comm = [0u8; 18];
            if f.read_exact(&mut comm).is_ok() {
                let frames = u32::from_be_bytes([comm[2], comm[3], comm[4], comm[5]]) as f64;
                let sr = decode_ieee80(&comm[8..18]);
                if sr > 0.0 && frames > 0.0 {
                    out.track.duration = Some(frames / sr);
                }
            }
        } else if (&id == b"NAME" || &id == b"AUTH") && size <= 8192 {
            let mut buf = vec![0u8; size as usize];
            if f.read_exact(&mut buf).is_ok() {
                let s = decode_latin1_or_cp1256(&buf);
                if &id == b"NAME" && out.track.title.is_empty() {
                    out.track.title = s;
                } else if &id == b"AUTH" && out.track.artist.is_empty() {
                    out.track.artist = s;
                }
            }
        } else if &id == b"ID3 " && size > 10 && size <= MAX_TAG_BLOCK_BYTES as u64 {
            let mut buf = vec![0u8; size as usize];
            if f.read_exact(&mut buf).is_ok() && &buf[..3] == b"ID3" {
                parse_id3v2_body(buf[3], buf[5], &buf[10..], want_cover, out);
            }
        }

        if next_pos <= pos {
            break;
        }
        pos = next_pos;
    }
}

fn decode_ieee80(b: &[u8]) -> f64 {
    let exp = (((b[0] as i32 & 0x7F) << 8) | b[1] as i32) - 16383;
    let mant = u64::from_be_bytes([b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9]]);
    if exp == -16383 || mant == 0 {
        return 0.0;
    }
    (mant as f64) * 2.0f64.powi(exp - 63)
}

fn decode_base64(input: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0u8;
    for &b in input {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => return None,
        };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xFF) as u8);
            if out.len() > MAX_COVER_BYTES + 4096 {
                return None;
            }
        }
    }
    Some(out)
}

// ---------------------------------------------------------------------------
// Dominant background colour extraction from premultiplied BGRA cover art
// ---------------------------------------------------------------------------

/// Extract 3 main background colours (`0xRRGGBB`, strongest first) from premultiplied BGRA pixels.
/// Prefers vivid, saturated mid-brightness tones over grey, black or white.
pub fn extract_cover_colors(bgra: &[u8], width: u32, height: u32) -> [u32; 3] {
    let total_px = (width as usize).saturating_mul(height as usize);
    if total_px == 0 || bgra.len() < total_px * 4 {
        return [0x3B5998, 0x263859, 0x17223B];
    }

    // 4-bit per channel RGB quantization (4096 buckets), sampling ~4000 pixels across the image.
    const BUCKETS: usize = 16 * 16 * 16;
    let mut count = vec![0u32; BUCKETS];
    let mut sum_r = vec![0u64; BUCKETS];
    let mut sum_g = vec![0u64; BUCKETS];
    let mut sum_b = vec![0u64; BUCKETS];

    let step = (total_px / 4096).max(1);
    let mut idx = 0usize;
    while idx < total_px {
        let off = idx * 4;
        let a = bgra[off + 3];
        if a >= 128 {
            let (b, g, r) = if a == 255 {
                (bgra[off] as u32, bgra[off + 1] as u32, bgra[off + 2] as u32)
            } else {
                let af = a as u32;
                (
                    ((bgra[off] as u32) * 255 / af).min(255),
                    ((bgra[off + 1] as u32) * 255 / af).min(255),
                    ((bgra[off + 2] as u32) * 255 / af).min(255),
                )
            };
            let bi = (((r >> 4) << 8) | ((g >> 4) << 4) | (b >> 4)) as usize;
            count[bi] += 1;
            sum_r[bi] += r as u64;
            sum_g[bi] += g as u64;
            sum_b[bi] += b as u64;
        }
        idx += step;
    }

    let mut candidates: Vec<(f32, u8, u8, u8)> = Vec::new();
    for bi in 0..BUCKETS {
        let c = count[bi];
        if c == 0 {
            continue;
        }
        let r = (sum_r[bi] / c as u64) as u8;
        let g = (sum_g[bi] / c as u64) as u8;
        let b = (sum_b[bi] / c as u64) as u8;

        let rf = r as f32 / 255.0;
        let gf = g as f32 / 255.0;
        let bf = b as f32 / 255.0;
        let max_c = rf.max(gf).max(bf);
        let min_c = rf.min(gf).min(bf);
        let chroma = max_c - min_c;
        let sat = if max_c > 1e-4 { chroma / max_c } else { 0.0 };
        let luma = 0.2126 * rf + 0.7152 * gf + 0.0722 * bf;

        // Strongly favour vivid mid-tone colours suitable for a backdrop; heavily penalize
        // near-black, near-white and desaturated greys (while keeping them as fallback for B&W covers).
        let vivid = if sat >= 0.20 && luma >= 0.12 && luma <= 0.88 {
            let luma_mid = 1.0 - ((luma - 0.45).abs() * 1.4).min(0.6);
            1.0 + 10.0 * sat * sat * luma_mid
        } else if sat >= 0.12 && luma >= 0.08 && luma <= 0.92 {
            0.35 + 2.0 * sat
        } else if luma < 0.08 || luma > 0.92 {
            0.03
        } else {
            0.08
        };

        let score = (c as f32).powf(0.6) * vivid;
        candidates.push((score, r, g, b));
    }

    candidates.sort_by(|a, b| b.0.total_cmp(&a.0));

    let mut picked: Vec<(u8, u8, u8)> = Vec::with_capacity(3);
    for min_dist_sq in [55i32 * 55, 28 * 28, 0] {
        for &(_, r, g, b) in &candidates {
            if picked.len() >= 3 {
                break;
            }
            let distinct = picked.iter().all(|&(pr, pg, pb)| {
                let dr = r as i32 - pr as i32;
                let dg = g as i32 - pg as i32;
                let db = b as i32 - pb as i32;
                dr * dr + dg * dg + db * db >= min_dist_sq
            });
            if distinct {
                picked.push((r, g, b));
            }
        }
        if picked.len() >= 3 {
            break;
        }
    }

    if picked.is_empty() {
        return [0x3B5998, 0x263859, 0x17223B];
    }
    while picked.len() < 3 {
        let (r, g, b) = picked[0];
        let k = if picked.len() == 1 { 0.72f32 } else { 0.48f32 };
        picked.push((
            (r as f32 * k) as u8,
            (g as f32 * k) as u8,
            (b as f32 * k) as u8,
        ));
    }

    let pack = |(r, g, b): (u8, u8, u8)| ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
    [pack(picked[0]), pack(picked[1]), pack(picked[2])]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_files_without_tags() {
        let f = |n: &str| {
            let mut t = TrackInfo::default();
            apply_filename_fallback(Path::new(n), &mut t);
            (t.artist, t.title)
        };
        let s = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(f("01 Artist - Title.mp3"), s("Artist", "Title"));
        assert_eq!(f("12. Title.mp3"), s("", "Title"));
        assert_eq!(f("3 - Title.mp3"), s("", "Title"));
        assert_eq!(f("99 Luftballons.mp3"), s("", "99 Luftballons"));
        assert_eq!(f("50 Cent - In Da Club.mp3"), s("50 Cent", "In Da Club"));
        assert_eq!(f("07 شادمهر - بهار.mp3"), s("شادمهر", "بهار"));
        assert_eq!(f("1989.mp3").1, "1989");
        assert_eq!(f("007.mp3").1, "007");
    }

    #[test]
    fn persian_in_latin_clothes_and_real_latin() {
        assert_eq!(decode_latin1_or_cp1256(&[0xD4, 0xC7, 0xCF, 0xE3, 0xE5, 0xD1]), "شادمهر");
        for w in ["Björk", "Céline Dion", "Motörhead", "Beyoncé", "Sigur Rós", "Mylène Farmer", "Zoë"] {
            let raw: Vec<u8> = w.chars().map(|c| c as u8).collect();
            assert_eq!(decode_latin1_or_cp1256(&raw), w);
        }
    }

    /// Cut, shifted and overwritten files of every container never panic, hang or ask for huge memory.
    #[test]
    fn damaged_files_are_harmless() {
        let dir = std::env::temp_dir().join(format!("rvp-tags-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let heads: [&[u8]; 8] = [
            b"ID3\x03\0\0\x7f\x7f\x7f\x7fAPIC\xff\xff\xff\xff\0\0\0image/jpeg\0",
            b"ID3\x04\0\0\0\0\x20\0TIT2\0\0\x7f\x7f\0\0\x03abc",
            b"fLaC\x84\xff\xff\xff\x06\xff\xff\xff\xff\xff\xff\xff",
            b"OggS\0\x02\0\0\0\0\0\0\0\0\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff",
            b"RIFF\xff\xff\xff\xffWAVELIST\xff\xff\xff\xffINFO",
            b"FORM\xff\xff\xff\xffAIFFNAME\xff\xff\xff\xff",
            b"\0\0\0\x08ftyp\0\0\0\0moov\xff\xff\xff\xffudta\0\0\0\0",
            &ASF_HEADER_GUID,
        ];
        let mut x = 0x1234_5678u32;
        for (k, h) in heads.iter().enumerate() {
            let p = dir.join(format!("{k}.mp3"));
            for len in [0usize, 5, 40, 700, 20_000] {
                let mut data = h.to_vec();
                data.extend((0..len).map(|_| {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    if x & 3 == 0 { 0xff } else { (x >> 8) as u8 }
                }));
                std::fs::write(&p, &data).unwrap();
                assert!(!read_audio_meta(&p, true).track.title.is_empty());
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
