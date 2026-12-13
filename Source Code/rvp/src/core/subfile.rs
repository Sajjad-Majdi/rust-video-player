//! Byte-preserving timing reader and writer for SRT, ASS/SSA and WebVTT. Text bytes of any 8-bit encoding are never
//! touched; UTF-16 files are decoded, edited and encoded again with their BOM.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cue {
    pub start: f64,
    pub end: f64,
    /// Somebody talks in it: not only a sound ("[door opens]") or a song line.
    pub spoken: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Style {
    /// 00:00:01,234
    Srt,
    /// 0:00:01.23
    Ass,
    /// 00:01.234 or 00:00:01.234
    Vtt,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Wide {
    No,
    Le,
    Be,
}

#[derive(Debug, Clone)]
pub struct SubFile {
    body: Vec<u8>,
    wide: Wide,
    style: Style,
    cues: Vec<Cue>,
    /// Byte ranges of the start and end stamps of each cue.
    spans: Vec<[(usize, usize); 2]>,
}

/// Reads h:mm:ss,mmm / mm:ss.mmm at the start of `b`. Returns seconds and length.
fn stamp(b: &[u8]) -> Option<(f64, usize)> {
    let mut parts = [0f64; 4];
    let (mut n, mut i) = (0usize, 0usize);
    loop {
        let s = i;
        while i < b.len() && b[i].is_ascii_digit() && i - s < 4 {
            i += 1;
        }
        if i == s || n == 4 {
            return None;
        }
        parts[n] = std::str::from_utf8(&b[s..i]).ok()?.parse().ok()?;
        n += 1;
        match b.get(i) {
            Some(b':') if n < 3 => i += 1,
            Some(b',') | Some(b'.') if n >= 2 => {
                let f = i + 1;
                let mut e = f;
                while e < b.len() && b[e].is_ascii_digit() {
                    e += 1;
                }
                if e == f {
                    return None;
                }
                let use_end = (f + 3).min(e);
                let frac: f64 = std::str::from_utf8(&b[f..use_end]).ok()?.parse().ok()?;
                let sec = parts[..n].iter().fold(0.0, |a, p| a * 60.0 + p);
                return Some((sec + frac / 10f64.powi((use_end - f) as i32), e));
            }
            _ => return None,
        }
    }
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
        i += 1;
    }
    i
}

pub fn parse_sub(bytes: &[u8]) -> Result<SubFile, String> {
    let (body, wide) = if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        let le = bytes[0] == 0xFF;
        let u: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| if le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) })
            .collect();
        (String::from_utf16_lossy(&u).into_bytes(), if le { Wide::Le } else { Wide::Be })
    } else {
        (bytes.to_vec(), Wide::No)
    };
    let head = &body[..body.len().min(4096)];
    let find = |n: &[u8]| head.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n));
    let style = if find(b"[script info]") || find(b"\ndialogue:") {
        Style::Ass
    } else if head.starts_with(b"WEBVTT") || head.starts_with(b"\xEF\xBB\xBFWEBVTT") {
        Style::Vtt
    } else {
        Style::Srt
    };
    let mut f = SubFile { body, wide, style, cues: Vec::new(), spans: Vec::new() };
    let mut pos = 0;
    while pos < f.body.len() {
        let end = f.body[pos..].iter().position(|b| *b == b'\n').map(|i| pos + i).unwrap_or(f.body.len());
        if let Some((mut cue, spans)) = line_times(&f.body[pos..end], style) {
            cue.spoken = is_spoken(cue_text(&f.body, pos, end, style));
            f.cues.push(cue);
            f.spans.push(spans.map(|(a, b)| (pos + a, pos + b)));
        }
        pos = end + 1;
    }
    if f.cues.is_empty() {
        return Err("This subtitle file has no timed lines.".into());
    }
    Ok(f)
}

/// The text of the cue whose time line is `body[pos..end]`.
fn cue_text(body: &[u8], pos: usize, end: usize, style: Style) -> &[u8] {
    if style == Style::Ass {
        let mut commas = 0;
        let at = body[pos..end].iter().position(|b| {
            commas += (*b == b',') as u8;
            commas == 9
        });
        return at.map(|i| &body[pos + i + 1..end]).unwrap_or(&[]);
    }
    let start = (end + 1).min(body.len());
    // Up to the first empty line.
    let mut p = start;
    while p < body.len() {
        let e = body[p..].iter().position(|b| *b == b'\n').map(|i| p + i).unwrap_or(body.len());
        if body[p..e].iter().all(|b| b.is_ascii_whitespace()) {
            break;
        }
        p = e + 1;
    }
    &body[start..p.min(body.len())]
}

/// False for sounds in brackets and for song lines. Works on any 8-bit text.
fn is_spoken(text: &[u8]) -> bool {
    if text.windows(3).any(|w| w == "\u{266A}".as_bytes() || w == "\u{266B}".as_bytes()) {
        return false;
    }
    let mut close = 0u8;
    for &b in text {
        if close != 0 {
            if b == close {
                close = 0;
            }
            continue;
        }
        match b {
            b'<' => close = b'>',
            b'{' => close = b'}',
            b'[' => close = b']',
            b'(' => close = b')',
            _ if b.is_ascii_alphanumeric() || b >= 0x80 => return true,
            _ => {}
        }
    }
    false
}

fn line_times(l: &[u8], style: Style) -> Option<(Cue, [(usize, usize); 2])> {
    let (a, b);
    if style == Style::Ass {
        if !l.get(..9)?.eq_ignore_ascii_case(b"dialogue:") {
            return None;
        }
        let c1 = l.iter().position(|b| *b == b',')?;
        a = skip_ws(l, c1 + 1);
        b = skip_ws(l, a + l[a..].iter().position(|b| *b == b',')? + 1);
    } else {
        a = skip_ws(l, 0);
        let arrow = l.windows(3).position(|w| w == b"-->")?;
        b = skip_ws(l, arrow + 3);
    }
    let (s, sl) = stamp(&l[a..])?;
    let (e, el) = stamp(&l[b..])?;
    Some((Cue { start: s, end: e, spoken: true }, [(a, a + sl), (b, b + el)]))
}

impl SubFile {
    pub fn cues(&self) -> &[Cue] {
        &self.cues
    }

    /// The same file with other times (seconds, one pair per cue).
    pub fn rewrite(&self, times: &[(f64, f64)]) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.body.len() + 64);
        let mut pos = 0;
        for (sp, t) in self.spans.iter().zip(times) {
            for ((a, b), v) in sp.iter().zip([t.0, t.1]) {
                out.extend_from_slice(&self.body[pos..*a]);
                out.extend_from_slice(self.format(v, &self.body[*a..*b]).as_bytes());
                pos = *b;
            }
        }
        out.extend_from_slice(&self.body[pos..]);
        if self.wide == Wide::No {
            return out;
        }
        let le = self.wide == Wide::Le;
        let mut w = if le { vec![0xFF, 0xFE] } else { vec![0xFE, 0xFF] };
        for u in String::from_utf8_lossy(&out).encode_utf16() {
            w.extend_from_slice(&if le { u.to_le_bytes() } else { u.to_be_bytes() });
        }
        w
    }

    fn format(&self, v: f64, old: &[u8]) -> String {
        let clamped = if v.is_finite() { v.max(0.0) } else { 0.0 };
        let ms = (clamped * 1000.0).round() as u64;
        match self.style {
            Style::Ass => {
                let cs = (ms + 5) / 10;
                format!("{}:{:02}:{:02}.{:02}", cs / 360_000, cs / 6000 % 60, cs / 100 % 60, cs % 100)
            }
            Style::Vtt if ms < 3_600_000 && old.iter().filter(|b| **b == b':').count() == 1 => {
                format!("{:02}:{:02}.{:03}", ms / 60_000, ms / 1000 % 60, ms % 1000)
            }
            _ => {
                let sep = if old.contains(&b'.') { '.' } else { ',' };
                format!("{:02}:{:02}:{:02}{}{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, sep, ms % 1000)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shift(b: &[u8], d: f64) -> Vec<u8> {
        let f = parse_sub(b).unwrap();
        let t: Vec<_> = f.cues().iter().map(|c| (c.start + d, c.end + d)).collect();
        f.rewrite(&t)
    }

    #[test]
    fn srt_keeps_every_other_byte() {
        // \xD3\xE1\xC7\xE3 is cp1256 text.
        let a = b"1\r\n00:00:01,000 --> 00:00:02,500\r\n\xD3\xE1\xC7\xE3\r\n\r\n2\r\n00:59:59,900 --> 01:00:01,000\r\nb\r\n";
        let b = b"1\r\n00:00:03,250 --> 00:00:04,750\r\n\xD3\xE1\xC7\xE3\r\n\r\n2\r\n01:00:02,150 --> 01:00:03,250\r\nb\r\n";
        assert_eq!(shift(a, 2.25), b.to_vec());
        assert_eq!(shift(a, 0.0), a.to_vec());
        assert!(shift(a, -5.0).starts_with(b"1\r\n00:00:00,000 --> 00:00:00,000"));
    }

    #[test]
    fn knows_lines_that_nobody_says() {
        let t = "1\n00:00:01,000 --> 00:00:02,000\n<i>[door opens]</i>\n\n2\n00:00:03,000 --> 00:00:04,000\n[Tom] Hi.\n\n\
                 3\n00:00:05,000 --> 00:00:06,000\n\u{266A} La la \u{266A}\n\n4\n00:00:07,000 --> 00:00:08,000\n(sighs)\n\u{0633}\u{0644}\u{0627}\u{0645}\n";
        let spoken: Vec<bool> = parse_sub(t.as_bytes()).unwrap().cues().iter().map(|c| c.spoken).collect();
        assert_eq!(spoken, [false, true, false, true]);
        let a = b"[Events]\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,{\\i1}(music)\nDialogue: 0,0:00:03.00,0:00:04.00,Default,,0,0,0,,Yes, sir\n";
        let spoken: Vec<bool> = parse_sub(a).unwrap().cues().iter().map(|c| c.spoken).collect();
        assert_eq!(spoken, [false, true]);
    }

    #[test]
    fn ass_and_vtt() {
        let a = b"[Script Info]\n[Events]\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,Hi, you, 0:00:09.00\n";
        let s = String::from_utf8(shift(a, 1.5)).unwrap();
        assert!(s.contains("Dialogue: 0,0:00:02.50,0:00:03.50,Default,,0,0,0,,Hi, you, 0:00:09.00"));
        let v = b"WEBVTT\n\n00:01.000 --> 00:02.000 align:start\nx\n";
        assert_eq!(String::from_utf8(shift(v, 60.0)).unwrap(), "WEBVTT\n\n01:01.000 --> 01:02.000 align:start\nx\n");
    }

    #[test]
    fn utf16_round_trip() {
        let t = "1\r\n00:00:01,000 --> 00:00:02,000\r\nسلام\r\n";
        let mut b = vec![0xFF, 0xFE];
        t.encode_utf16().for_each(|u| b.extend_from_slice(&u.to_le_bytes()));
        assert_eq!(shift(&b, 0.0), b);
        assert!(parse_sub(b"no times here").is_err());
    }
}
