//! Minimal ZIP reader (stored and deflate) for downloaded subtitle archives.

const MAX_TOTAL: usize = 50 << 20;

fn le(b: &[u8], at: usize, n: usize) -> Option<usize> {
    Some(b.get(at..at + n)?.iter().rev().fold(0usize, |a, x| a << 8 | *x as usize))
}

pub fn read_zip(b: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    read(b).ok_or_else(|| "The subtitle archive is damaged.".to_string())
}

fn read(b: &[u8]) -> Option<Vec<(String, Vec<u8>)>> {
    let low = b.len().saturating_sub(66_000);
    let eocd = (low..=b.len().checked_sub(22)?).rev().find(|i| b[*i..].starts_with(b"PK\x05\x06"))?;
    let count = le(b, eocd + 10, 2)?;
    let mut p = le(b, eocd + 16, 4)?;
    let mut out = Vec::new();
    let mut total = 0;
    for _ in 0..count {
        if !b.get(p..)?.starts_with(b"PK\x01\x02") {
            return None;
        }
        let (flags, method) = (le(b, p + 8, 2)?, le(b, p + 10, 2)?);
        let (packed, size) = (le(b, p + 20, 4)?, le(b, p + 24, 4)?);
        let (nl, el, cl) = (le(b, p + 28, 2)?, le(b, p + 30, 2)?, le(b, p + 32, 2)?);
        let local = le(b, p + 42, 4)?;
        let name = String::from_utf8_lossy(b.get(p + 46..p + 46 + nl)?).into_owned();
        p += 46 + nl + el + cl;
        if name.ends_with('/') || flags & 1 != 0 {
            continue;
        }
        total += size;
        if total > MAX_TOTAL {
            return None;
        }
        let data = local + 30 + le(b, local + 26, 2)? + le(b, local + 28, 2)?;
        let raw = b.get(data..data + packed)?;
        let body = match method {
            0 => raw.to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(raw, size).ok()?,
            _ => continue,
        };
        out.push((name, body));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zip(files: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let (mut out, mut dir) = (Vec::new(), Vec::new());
        for (n, d, deflate) in files {
            let body = if *deflate { miniz_oxide::deflate::compress_to_vec(d, 6) } else { d.to_vec() };
            let at = out.len() as u32;
            let mut h = vec![20, 0, 0, 0, if *deflate { 8 } else { 0 }, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            h.extend((body.len() as u32).to_le_bytes());
            h.extend((d.len() as u32).to_le_bytes());
            h.extend((n.len() as u16).to_le_bytes());
            h.extend([0, 0]);
            out.extend(b"PK\x03\x04");
            out.extend(&h);
            out.extend(n.as_bytes());
            out.extend(&body);
            dir.extend(b"PK\x01\x02\x14\x00");
            dir.extend(&h);
            dir.extend([0; 10]);
            dir.extend(at.to_le_bytes());
            dir.extend(n.as_bytes());
        }
        let at = out.len() as u32;
        out.extend(&dir);
        out.extend(b"PK\x05\x06\x00\x00\x00\x00");
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((dir.len() as u32).to_le_bytes());
        out.extend(at.to_le_bytes());
        out.extend([0, 0]);
        out
    }

    #[test]
    fn stored_and_deflated() {
        let long = b"abcabcabcabcabcabcabcabcabcabc".repeat(50);
        let z = zip(&[("a.srt", b"hello", false), ("d/", b"", false), ("d/b.srt", &long, true)]);
        let f = read_zip(&z).unwrap();
        assert_eq!(f, vec![("a.srt".into(), b"hello".to_vec()), ("d/b.srt".into(), long)]);
        assert!(read_zip(b"not a zip at all, really not one").is_err());
        assert!(read_zip(b"").is_err());
        assert!(read_zip(&z[..z.len() - 30]).is_err());
    }
}
