//! Reads a release file name ("The.Matrix.1999.1080p.BluRay.x264-GRP") and scores subtitle releases against it.

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub title: String,
    pub year: Option<u16>,
    pub season: Option<u16>,
    pub episode: Option<u16>,
    pub resolution: Option<&'static str>,
    pub source: Option<&'static str>,
    /// Lowercase words of the whole name.
    pub tokens: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchKind {
    ExactRelease,
    SameQuality,
    TitleOnly,
}

fn num(s: &str) -> Option<u16> {
    (!s.is_empty() && s.len() <= 4 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten()
}

/// "s05e14", "s05", "1x02", "s01e01e02".
fn episode_tag(t: &str) -> Option<(u16, Option<u16>)> {
    if let Some(rest) = t.strip_prefix('s') {
        let (s, e) = match rest.find('e') {
            Some(i) => (&rest[..i], Some(&rest[i + 1..])),
            None => (rest, None),
        };
        if s.is_empty() || s.len() > 2 {
            return None;
        }
        let season = num(s)?;
        return match e {
            Some(e) => Some((season, Some(num(e.split('e').next().unwrap_or(""))?))),
            None if s.len() == 2 => Some((season, None)),
            None => None,
        };
    }
    let (a, b) = t.split_once('x')?;
    (a.len() <= 2 && (2..=3).contains(&b.len())).then(|| Some((num(a)?, Some(num(b)?)))).flatten()
}

fn resolution(t: &str) -> Option<&'static str> {
    Some(match t {
        "2160p" | "4k" | "uhd" => "2160p",
        "1080p" | "1080i" => "1080p",
        "720p" => "720p",
        "576p" | "480p" => "480p",
        _ => return None,
    })
}

/// Source family. All web sources share one timing, so they count as one family.
fn source(t: &str, next: &str) -> Option<&'static str> {
    Some(match (t, next) {
        ("web", _) | ("webdl", _) | ("webrip", _) | ("hdrip", _) | ("webhd", _) => "web",
        ("blu", "ray") | ("bluray", _) | ("bdrip", _) | ("brrip", _) | ("bdremux", _) | ("remux", _) => "bluray",
        ("hdtv", _) | ("pdtv", _) => "hdtv",
        ("dvd", _) | ("dvdrip", _) | ("dvdscr", _) => "dvd",
        ("cam", _) | ("camrip", _) | ("hdcam", _) | ("hdts", _) | ("telesync", _) => "cam",
        _ => return None,
    })
}

pub fn parse_release(stem: &str) -> ReleaseInfo {
    let words: Vec<&str> = stem
        .split(|c: char| c.is_whitespace() || "._-[](){}+".contains(c))
        .filter(|w| !w.is_empty())
        .collect();
    let tokens: Vec<String> = words.iter().map(|w| w.to_lowercase()).collect();
    let mut info = ReleaseInfo::default();
    let mut end = tokens.len();
    // The year is the last 19xx/20xx word before the quality tags, so "2012.2009.1080p" and "Blade.Runner.2049.2017" work.
    for i in 0..tokens.len() {
        let t = tokens[i].as_str();
        let next = tokens.get(i + 1).map(String::as_str).unwrap_or("");
        if i > 0 && t.len() == 4 && num(t).map(|y| (1900..=2099).contains(&y)).unwrap_or(false) && info.resolution.is_none() && info.source.is_none() {
            info.year = num(t);
            end = if info.season.is_some() { end.min(i) } else { i };
            continue;
        }
        if info.season.is_none() {
            if let Some((s, e)) = episode_tag(t) {
                info.season = Some(s);
                info.episode = e;
                end = end.min(i);
                continue;
            }
            if t == "season" && num(next).is_some() {
                info.season = num(next);
                end = end.min(i);
                continue;
            }
        }
        if t == "episode" && info.episode.is_none() && num(next).is_some() {
            info.episode = num(next);
            end = end.min(i);
            continue;
        }
        if i > 0 {
            if info.resolution.is_none() {
                if let Some(r) = resolution(t) {
                    info.resolution = Some(r);
                    end = end.min(i);
                }
            }
            if info.source.is_none() && (end < tokens.len() || next == "dl" || next == "rip" || t != "web") {
                if let Some(s) = source(t, next) {
                    info.source = Some(s);
                    end = end.min(i);
                }
            }
        }
    }
    info.title = words[..end].join(" ");
    info.tokens = tokens;
    info
}

/// How well a subtitle made for `names` fits `video`. `None` when it is for another episode.
pub fn score_release(video: &ReleaseInfo, names: &[String]) -> Option<(MatchKind, f32, usize)> {
    let mut best: Option<(MatchKind, f32, usize)> = None;
    let mut other_episode = false;
    for (i, n) in names.iter().enumerate() {
        let c = parse_release(n);
        if video.season.is_some() && c.season.is_some() && (c.season != video.season || (c.episode.is_some() && c.episode != video.episode)) {
            other_episode = true;
            continue;
        }
        let common = video.tokens.iter().filter(|t| c.tokens.contains(t)).count() as f32;
        let dice = 2.0 * common / (video.tokens.len() + c.tokens.len()).max(1) as f32;
        let same_source = video.source.is_some() && video.source == c.source;
        let same_res = video.resolution.is_some() && video.resolution == c.resolution;
        let group = video.tokens.len() > 3 && video.tokens.last() == c.tokens.last();
        let kind = if dice >= 0.9 || (same_source && group && dice >= 0.6) {
            MatchKind::ExactRelease
        } else if same_source {
            MatchKind::SameQuality
        } else {
            MatchKind::TitleOnly
        };
        let score = (dice * 0.7 + same_source as u8 as f32 * 0.2 + same_res as u8 as f32 * 0.1).min(1.0);
        if best.map(|b| (kind, -score) < (b.0, -b.1)).unwrap_or(true) {
            best = Some((kind, score, i));
        }
    }
    if best.is_none() && !other_episode {
        return Some((MatchKind::TitleOnly, 0.0, 0));
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_names() {
        let r = parse_release("The.Matrix.1999.1080p.BluRay.x264-GROUP");
        assert_eq!((r.title.as_str(), r.year, r.resolution, r.source), ("The Matrix", Some(1999), Some("1080p"), Some("bluray")));
        let r = parse_release("Breaking.Bad.S05E14.720p.WEB-DL.DD5.1.H.264-NTb");
        assert_eq!((r.title.as_str(), r.season, r.episode, r.source), ("Breaking Bad", Some(5), Some(14), Some("web")));
        let r = parse_release("Movie Name (2023) [1080p] [WEBRip] [YTS.MX]");
        assert_eq!((r.title.as_str(), r.year, r.source), ("Movie Name", Some(2023), Some("web")));
        let r = parse_release("Blade.Runner.2049.2017.2160p.UHD.BluRay");
        assert_eq!((r.title.as_str(), r.year), ("Blade Runner 2049", Some(2017)));
        let r = parse_release("Friends 1x02 The One");
        assert_eq!((r.title.as_str(), r.season, r.episode), ("Friends", Some(1), Some(2)));
        let r = parse_release("Charlottes Web 2006 720p");
        assert_eq!((r.title.as_str(), r.year), ("Charlottes Web", Some(2006)));
        assert_eq!(parse_release("holiday video").title, "holiday video");
    }

    #[test]
    fn ranks_releases() {
        let v = parse_release("Dune.2021.1080p.WEB-DL.x264-EVO");
        let s = |n: &str| score_release(&v, &[n.to_string()]).unwrap().0;
        assert_eq!(s("Dune.2021.1080p.WEB-DL.x264-EVO"), MatchKind::ExactRelease);
        assert_eq!(s("Dune.2021.720p.WEBRip.x265-RARBG"), MatchKind::SameQuality);
        assert_eq!(s("Dune.2021.1080p.BluRay.x264-SPARKS"), MatchKind::TitleOnly);
        let e = parse_release("Show.S01E02.720p.HDTV");
        assert!(score_release(&e, &["Show.S01E03.720p.HDTV".into()]).is_none());
        assert!(score_release(&e, &["Show.S01.720p.HDTV".into()]).is_some());
    }
}
