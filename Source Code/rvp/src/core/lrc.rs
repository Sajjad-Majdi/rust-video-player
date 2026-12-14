use std::fs;
use std::path::{Path, PathBuf};

use crate::core::subtitles::{decode_subtitle_bytes, persianize_letters, DetectedEncoding};

const MAX_LRC_BYTES: u64 = 4 * 1024 * 1024;

/// One timed lyric line parsed from a `.lrc` file.
#[derive(Debug, Clone, PartialEq)]
pub struct LrcCue {
    pub time: f64,
    pub text: String,
}

/// Synchronized lyrics parsed from a same-name `.lrc` file beside a song.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LrcTrack {
    cues: Vec<LrcCue>,
}

impl LrcTrack {
    /// Load a same-name `.lrc` file next to `audio_path`, if present and valid.
    pub fn load_beside_audio(audio_path: &Path) -> Option<Self> {
        let lrc_path = find_beside_lrc(audio_path)?;
        let meta = fs::metadata(&lrc_path).ok()?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_LRC_BYTES {
            return None;
        }
        let bytes = fs::read(&lrc_path).ok()?;
        let (mut text, enc) = decode_subtitle_bytes(&bytes);
        if enc == DetectedEncoding::Windows1256 {
            text = persianize_letters(&text);
        }
        let track = Self::parse(&text);
        (!track.cues.is_empty()).then_some(track)
    }

    /// Parse standard (and enhanced) LRC text into sorted timed cues.
    pub fn parse(text: &str) -> Self {
        let mut offset_ms: f64 = 0.0;
        let mut raw_cues: Vec<(f64, String)> = Vec::new();

        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() {
                continue;
            }
            let mut rest = line;
            let mut times = Vec::new();
            while rest.starts_with('[') {
                let Some(close) = rest.find(']') else {
                    break;
                };
                let tag = &rest[1..close];
                if let Some(sec) = parse_lrc_timestamp(tag) {
                    times.push(sec);
                    rest = &rest[close + 1..];
                } else if times.is_empty() {
                    if let Some(val) = tag
                        .strip_prefix("offset:")
                        .or_else(|| tag.strip_prefix("OFFSET:"))
                    {
                        if let Ok(ms) = val.trim().parse::<f64>() {
                            if ms.is_finite() {
                                offset_ms = ms;
                            }
                        }
                    }
                    break;
                } else {
                    break;
                }
            }
            if times.is_empty() {
                continue;
            }
            let lyric = strip_inline_timestamps(rest).trim().to_string();
            for t in times {
                raw_cues.push((t, lyric.clone()));
            }
        }

        let shift = offset_ms / 1000.0;
        let mut cues: Vec<LrcCue> = raw_cues
            .into_iter()
            .map(|(t, text)| LrcCue {
                time: (t - shift).max(0.0),
                text,
            })
            .collect();
        cues.sort_by(|a, b| a.time.total_cmp(&b.time));
        Self { cues }
    }

    pub fn is_empty(&self) -> bool {
        self.cues.is_empty()
    }

    /// Active lyric line at playback time `pos` seconds (`""` before the first cue or during blank breaks).
    pub fn line_at(&self, pos: f64) -> &str {
        if self.cues.is_empty() || !pos.is_finite() || pos < 0.0 {
            return "";
        }
        let idx = self.cues.partition_point(|c| c.time <= pos);
        if idx == 0 {
            ""
        } else {
            &self.cues[idx - 1].text
        }
    }
}

fn find_beside_lrc(audio_path: &Path) -> Option<PathBuf> {
    let candidate = audio_path.with_extension("lrc");
    if candidate.is_file() {
        return Some(candidate);
    }
    None
}

/// Parse `mm:ss`, `mm:ss.xx`, `mm:ss.xxx`, or `mm:ss:xx` into seconds.
fn parse_lrc_timestamp(tag: &str) -> Option<f64> {
    let s = tag.trim();
    let colon = s.find(':')?;
    let mins: u64 = s[..colon].parse().ok()?;
    let sec_part = &s[colon + 1..];
    let (secs_str, frac_str) = if let Some(dot) = sec_part.find('.') {
        (&sec_part[..dot], Some(&sec_part[dot + 1..]))
    } else if let Some(c2) = sec_part.find(':') {
        (&sec_part[..c2], Some(&sec_part[c2 + 1..]))
    } else {
        (sec_part, None)
    };
    let secs: u64 = secs_str.parse().ok()?;
    let frac = match frac_str {
        Some(f) if !f.is_empty() && f.len() <= 6 && f.bytes().all(|b| b.is_ascii_digit()) => {
            let v: u64 = f.parse().ok()?;
            v as f64 / 10f64.powi(f.len() as i32)
        }
        Some(_) => return None,
        None => 0.0,
    };
    Some((mins * 60 + secs) as f64 + frac)
}

/// Strip enhanced-LRC inline word timestamps (`<00:12.34>`).
fn strip_inline_timestamps(s: &str) -> String {
    if !s.contains('<') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        if let Some(close) = after.find('>') {
            let inner = &after[..close];
            if parse_lrc_timestamp(inner).is_some() {
                rest = &after[close + 1..];
                continue;
            }
        }
        out.push('<');
        rest = after;
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_times_offset_and_word_marks() {
        let t = LrcTrack::parse("[ar:x]\r\n[offset:+500]\n[00:02.50]two\n[00:01.5][01:00.250]<00:01.50>one <00:02.00>word\n[00:05.00]\n[bad]text\n[00:xx]no\nplain");
        assert_eq!(t.line_at(0.9), "");
        assert_eq!(t.line_at(1.0), "one word");
        assert_eq!(t.line_at(2.1), "two");
        assert_eq!(t.line_at(5.0), "");
        assert_eq!(t.line_at(60.0), "one word");
        assert_eq!(t.line_at(f64::NAN), "");
        assert!(LrcTrack::parse("[ti:nothing]\nhi").is_empty());
    }
}
