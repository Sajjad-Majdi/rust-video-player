//! SubSource and SubDL online subtitle providers: search, ranking, balancing, download and zip selection.

use std::collections::HashSet;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use serde_json::Value;

use crate::core::release::{parse_release, score_release, MatchKind, ReleaseInfo};
use crate::core::subfile::parse_sub;
use crate::core::zipread::read_zip;
use crate::pipe::PIPE_ENV;
use crate::subs::keys::ProviderKeys;
use crate::subs::net::{self, url_encode, HttpResponse, NetError};
use crate::ui_api::HitView;

pub const SUBS_BASE_ENV: &str = "RVP_SUBS_BASE";

const SUBSOURCE_HOST: &str = "https://api.subsource.net";
const SUBDL_API_HOST: &str = "https://api.subdl.com";
const SUBDL_DL_HOST: &str = "https://dl.subdl.com";

const MAX_TOTAL_HITS: usize = 60;
const MIN_PER_LANG: usize = 15;
const MAX_RETRY_WAIT_SECS: u64 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProviderKind {
    SubSource,
    SubDL,
}

impl ProviderKind {
    pub fn display_name(self) -> &'static str {
        match self {
            ProviderKind::SubSource => "SubSource",
            ProviderKind::SubDL => "SubDL",
        }
    }
}

/// Download target stored alongside each `HitView` in the search result list.
#[derive(Debug, Clone)]
pub struct HitRecord {
    pub view: HitView,
    pub provider_kind: ProviderKind,
    /// SubSource subtitleId or SubDL relative/full download URL.
    pub download_ref: String,
    pub match_kind: MatchKind,
    pub score: f32,
}

#[derive(Debug, Clone)]
pub struct SearchOutcome {
    pub hits: Vec<HitRecord>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone)]
struct RawHit {
    provider: ProviderKind,
    lang: String,
    release_names: Vec<String>,
    hearing_impaired: bool,
    downloads: Option<u32>,
    download_ref: String,
}

#[derive(Debug, Clone)]
struct Endpoints {
    subsource: String,
    subdl_api: String,
    subdl_dl: String,
    allow_local_http: bool,
}

impl Endpoints {
    fn from_env() -> Self {
        let pipe_on = env::var_os(PIPE_ENV).is_some_and(|v| !v.is_empty());
        if pipe_on {
            if let Ok(raw) = env::var(SUBS_BASE_ENV) {
                let base = raw.trim().trim_end_matches('/');
                if !base.is_empty() {
                    return Self {
                        subsource: base.to_string(),
                        subdl_api: base.to_string(),
                        subdl_dl: base.to_string(),
                        allow_local_http: base.starts_with("http://"),
                    };
                }
            }
        }
        Self {
            subsource: SUBSOURCE_HOST.to_string(),
            subdl_api: SUBDL_API_HOST.to_string(),
            subdl_dl: SUBDL_DL_HOST.to_string(),
            allow_local_http: false,
        }
    }
}

/// Normalize requested language codes; falls back to `["en"]` when empty.
pub fn normalize_langs(langs: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for raw in langs {
        let norm = normalize_iso_lang(raw);
        if !norm.is_empty() && !out.iter().any(|x| x == &norm) {
            out.push(norm);
        }
    }
    if out.is_empty() {
        out.push("en".to_string());
    }
    out
}

pub fn subsource_lang_name(iso: &str) -> Option<&'static str> {
    match iso.trim().to_ascii_lowercase().as_str() {
        "fa" => Some("farsi_persian"),
        "en" => Some("english"),
        "ar" => Some("arabic"),
        "tr" => Some("turkish"),
        "fr" => Some("french"),
        "de" => Some("german"),
        "es" => Some("spanish"),
        "it" => Some("italian"),
        "ru" => Some("russian"),
        "pt" => Some("portuguese"),
        "ja" => Some("japanese"),
        "ko" => Some("korean"),
        "zh" => Some("chinese_bg_code"),
        "hi" => Some("hindi"),
        "ur" => Some("urdu"),
        "ku" => Some("kurdish"),
        _ => None,
    }
}

pub fn normalize_iso_lang(raw: &str) -> String {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "fa" | "per" | "fas" | "persian" | "farsi" | "farsi_persian" | "farsi/persian" => "fa".into(),
        "en" | "eng" | "english" => "en".into(),
        "ar" | "ara" | "arabic" => "ar".into(),
        "tr" | "tur" | "turkish" => "tr".into(),
        "fr" | "fre" | "fra" | "french" => "fr".into(),
        "de" | "ger" | "deu" | "german" => "de".into(),
        "es" | "spa" | "spanish" => "es".into(),
        "it" | "ita" | "italian" => "it".into(),
        "ru" | "rus" | "russian" => "ru".into(),
        "pt" | "por" | "portuguese" | "brazillian_portuguese" | "brazilian_portuguese" => "pt".into(),
        "ja" | "jpn" | "japanese" => "ja".into(),
        "ko" | "kor" | "korean" => "ko".into(),
        "zh" | "chi" | "zho" | "chinese" | "chinese_bg_code" | "chinese_big5_code" | "zh_bg" | "zh_big5" => "zh".into(),
        "hi" | "hin" | "hindi" => "hi".into(),
        "ur" | "urd" | "urdu" => "ur".into(),
        "ku" | "kur" | "kurdish" => "ku".into(),
        other if other.len() == 2 && other.bytes().all(|b| b.is_ascii_alphabetic()) => other.into(),
        _ => String::new(),
    }
}

/// Search all configured providers in parallel, score, dedupe and balance across chosen languages.
pub fn search_all(
    video: &ReleaseInfo,
    langs: &[String],
    keys: &ProviderKeys,
    cancel: &AtomicBool,
) -> Result<SearchOutcome, String> {
    if video.title.trim().is_empty() {
        return Err("Could not tell the title of this video.".to_string());
    }
    let langs = normalize_langs(langs);
    let ep = Endpoints::from_env();

    let (ss_res, sd_res) = thread::scope(|s| {
        let ss_handle = keys.subsource.as_deref().map(|key| {
            let ep = &ep;
            let langs = &langs;
            s.spawn(move || search_subsource(video, langs, key, ep, cancel))
        });
        let sd_handle = keys.subdl.as_deref().map(|key| {
            let ep = &ep;
            let langs = &langs;
            s.spawn(move || search_subdl(video, langs, key, ep, cancel))
        });
        let ss = ss_handle.map(|h| h.join().unwrap_or_else(|_| Err("Search failed.".into())));
        let sd = sd_handle.map(|h| h.join().unwrap_or_else(|_| Err("Search failed.".into())));
        (ss, sd)
    });

    if cancel.load(Ordering::Relaxed) {
        return Err("Canceled.".to_string());
    }

    let mut raw_hits = Vec::new();
    let mut notes = Vec::new();
    let mut any_ok = false;
    let mut last_err: Option<String> = None;

    for (kind, res) in [
        (ProviderKind::SubSource, ss_res),
        (ProviderKind::SubDL, sd_res),
    ] {
        if let Some(r) = res {
            match r {
                Ok(mut list) => {
                    any_ok = true;
                    raw_hits.append(&mut list);
                }
                Err(msg) => {
                    notes.push(format!("{}: {}", kind.display_name(), msg));
                    last_err = Some(msg);
                }
            }
        }
    }

    if !any_ok {
        return Err(last_err.unwrap_or_else(|| "Could not search for subtitles.".to_string()));
    }

    let hits = rank_dedupe_balance(video, raw_hits, &langs);
    Ok(SearchOutcome { hits, notes })
}

/// Download a hit archive, pick the best subtitle file inside, and save it beside the video
/// (or under `<data_dir>/subs/` if the video folder is not writable).
pub fn download_and_save(
    hit: &HitRecord,
    video_path: &Path,
    video_release: &ReleaseInfo,
    data_dir: &Path,
    keys: &ProviderKeys,
    cancel: &AtomicBool,
) -> Result<PathBuf, String> {
    let ep = Endpoints::from_env();
    let bytes = match hit.provider_kind {
        ProviderKind::SubSource => {
            let key = keys
                .subsource
                .as_deref()
                .ok_or_else(|| "Subtitle service key is missing.".to_string())?;
            let url = format!(
                "{}/api/v1/subtitles/{}/download",
                ep.subsource,
                url_encode(&hit.download_ref)
            );
            let resp = get_with_retry(&url, &[("X-API-Key", key)], cancel, ep.allow_local_http)?;
            resp.body
        }
        ProviderKind::SubDL => {
            let url = build_subdl_download_url(&ep.subdl_dl, &hit.download_ref);
            let resp = get_with_retry(&url, &[], cancel, ep.allow_local_http)?;
            resp.body
        }
    };

    if cancel.load(Ordering::Relaxed) {
        return Err("Canceled.".to_string());
    }

    let (ext, sub_bytes) = extract_best_subtitle(&bytes, video_release)?;
    save_subtitle_file(video_path, data_dir, &hit.view.lang, &ext, &sub_bytes)
}

fn build_subdl_download_url(dl_base: &str, url_ref: &str) -> String {
    let trimmed = url_ref.trim();
    if let Some(rest) = trimmed
        .strip_prefix("https://dl.subdl.com")
        .or_else(|| trimmed.strip_prefix("http://dl.subdl.com"))
    {
        return format!("{dl_base}{rest}");
    }
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        return trimmed.to_string();
    }
    if trimmed.starts_with('/') {
        format!("{dl_base}{trimmed}")
    } else {
        format!("{dl_base}/{trimmed}")
    }
}

/// HTTP GET with single retry on 429 (max 5 s wait) and user-friendly error messages.
fn get_with_retry(
    url: &str,
    headers: &[(&str, &str)],
    cancel: &AtomicBool,
    allow_local_http: bool,
) -> Result<HttpResponse, String> {
    for attempt in 0..2 {
        let resp = net::get(url, headers, cancel, allow_local_http)
            .map_err(|e: NetError| e.user_message().to_string())?;
        if resp.status == 429 {
            if attempt == 0 {
                let wait_secs = resp
                    .retry_after_secs
                    .unwrap_or(2)
                    .clamp(1, MAX_RETRY_WAIT_SECS);
                if !sleep_cancelable(Duration::from_secs(wait_secs), cancel) {
                    return Err("Canceled.".to_string());
                }
                continue;
            }
            return Err("Too many requests. Please wait a moment and try again.".to_string());
        }
        if resp.status == 401 || resp.status == 403 {
            return Err("Subtitle service access was rejected.".to_string());
        }
        if resp.status == 404 {
            return Ok(resp);
        }
        if resp.status >= 500 {
            return Err("The subtitle service is temporarily unavailable.".to_string());
        }
        if !(200..300).contains(&resp.status) {
            return Err("Could not reach the subtitle service.".to_string());
        }
        return Ok(resp);
    }
    Err("Too many requests. Please wait a moment and try again.".to_string())
}

fn sleep_cancelable(dur: Duration, cancel: &AtomicBool) -> bool {
    let mut left = dur;
    let step = Duration::from_millis(50);
    while !left.is_zero() {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        let s = left.min(step);
        thread::sleep(s);
        left = left.saturating_sub(s);
    }
    !cancel.load(Ordering::Relaxed)
}

// ---------------------------------------------------------------------------
// SubSource
// ---------------------------------------------------------------------------

fn search_subsource(
    video: &ReleaseInfo,
    langs: &[String],
    api_key: &str,
    ep: &Endpoints,
    cancel: &AtomicBool,
) -> Result<Vec<RawHit>, String> {
    let mut search_url = format!(
        "{}/api/v1/movies/search?searchType=text&q={}",
        ep.subsource,
        url_encode(&video.title)
    );
    if let Some(season) = video.season {
        search_url.push_str(&format!("&season={season}"));
    }
    let headers = [("X-API-Key", api_key), ("Accept", "application/json")];
    let resp = get_with_retry(&search_url, &headers, cancel, ep.allow_local_http)?;
    if resp.status == 404 {
        return Ok(Vec::new());
    }
    let val: Value = serde_json::from_slice(&resp.body)
        .map_err(|_| "Unexpected response from the subtitle service.".to_string())?;

    let Some(movie_id) = pick_subsource_movie(&val, video) else {
        return Ok(Vec::new());
    };

    let mut out = Vec::new();
    for lang in langs {
        if cancel.load(Ordering::Relaxed) {
            return Err("Canceled.".to_string());
        }
        let Some(ss_lang) = subsource_lang_name(lang) else {
            continue;
        };
        let mut sub_url = format!(
            "{}/api/v1/subtitles?movieId={}&language={}&limit=100",
            ep.subsource,
            url_encode(&movie_id),
            url_encode(ss_lang)
        );
        if let Some(s) = video.season {
            sub_url.push_str(&format!("&seasonNumber={s}"));
        }
        if let Some(e) = video.episode {
            sub_url.push_str(&format!("&episodeNumber={e}"));
        }
        let sub_resp = get_with_retry(&sub_url, &headers, cancel, ep.allow_local_http)?;
        if sub_resp.status == 404 {
            continue;
        }
        let sub_val: Value = serde_json::from_slice(&sub_resp.body)
            .map_err(|_| "Unexpected response from the subtitle service.".to_string())?;
        parse_subsource_subtitles(&sub_val, lang, &mut out);
    }
    Ok(out)
}

fn pick_subsource_movie(val: &Value, video: &ReleaseInfo) -> Option<String> {
    let data = val.get("data").and_then(Value::as_array)?;
    let want_title = normalize_title(&video.title);
    if want_title.is_empty() {
        return None;
    }
    let want_tv = video.season.is_some();

    let mut best: Option<((u8, u8, u8, usize), String)> = None;
    for (idx, item) in data.iter().enumerate() {
        let Some(movie_id) = value_as_id(item.get("movieId").or_else(|| item.get("id"))) else {
            continue;
        };
        let title = item.get("title").and_then(Value::as_str).unwrap_or("");
        let alt = item
            .get("alternateTitle")
            .and_then(Value::as_str)
            .unwrap_or("");
        let title_fit = title_match_score(&want_title, title)
            .max(title_match_score(&want_title, alt));
        if title_fit == 0 {
            continue;
        }

        let cand_year = value_as_u16(item.get("releaseYear").or_else(|| item.get("year")));
        let year_fit = match (video.year, cand_year) {
            (Some(y), Some(cy)) if y == cy => 2u8,
            (Some(_), Some(_)) => continue, // known year mismatch
            (Some(_), None) => 1u8,
            (None, _) => 1u8,
        };

        let type_fit = match item.get("type").and_then(Value::as_str) {
            Some(t) => {
                let is_tv = t.to_ascii_lowercase().contains("tv")
                    || t.to_ascii_lowercase().contains("series");
                if is_tv == want_tv { 1u8 } else { 0u8 }
            }
            None => 0u8,
        };

        let key = (year_fit, title_fit, type_fit, usize::MAX - idx);
        if best.as_ref().map(|b| key > b.0).unwrap_or(true) {
            best = Some((key, movie_id));
        }
    }
    best.map(|(_, id)| id)
}

fn parse_subsource_subtitles(val: &Value, requested_lang: &str, out: &mut Vec<RawHit>) {
    let Some(arr) = val.get("data").and_then(Value::as_array) else {
        return;
    };
    for item in arr {
        if value_as_bool(item.get("commentary")) {
            continue;
        }
        let Some(sub_id) = value_as_id(item.get("subtitleId").or_else(|| item.get("id"))) else {
            continue;
        };
        let mut names = Vec::new();
        match item.get("releaseInfo") {
            Some(Value::String(s)) => push_non_empty(&mut names, s),
            Some(Value::Array(list)) => {
                for v in list {
                    if let Some(s) = v.as_str() {
                        push_non_empty(&mut names, s);
                    }
                }
            }
            _ => {}
        }
        if names.is_empty() {
            if let Some(s) = item.get("name").and_then(Value::as_str) {
                push_non_empty(&mut names, s);
            }
        }
        if names.is_empty() {
            continue;
        }

        let lang_raw = item.get("language").and_then(Value::as_str).unwrap_or("");
        let lang = {
            let n = normalize_iso_lang(lang_raw);
            if n.is_empty() {
                requested_lang.to_string()
            } else {
                n
            }
        };
        let hi = value_as_bool(item.get("hearingImpaired").or_else(|| item.get("hi")));
        let downloads = value_as_u32(
            item.get("downloads")
                .or_else(|| item.get("downloadCount"))
                .or_else(|| item.get("download_count")),
        );

        out.push(RawHit {
            provider: ProviderKind::SubSource,
            lang,
            release_names: names,
            hearing_impaired: hi,
            downloads,
            download_ref: sub_id,
        });
    }
}

// ---------------------------------------------------------------------------
// SubDL
// ---------------------------------------------------------------------------

fn search_subdl(
    video: &ReleaseInfo,
    langs: &[String],
    api_key: &str,
    ep: &Endpoints,
    cancel: &AtomicBool,
) -> Result<Vec<RawHit>, String> {
    let kind = if video.season.is_some() { "tv" } else { "movie" };
    let lang_param: String = langs
        .iter()
        .map(|l| l.to_ascii_uppercase())
        .collect::<Vec<_>>()
        .join(",");
    let mut url = format!(
        "{}/api/v1/subtitles?api_key={}&film_name={}&type={}",
        ep.subdl_api,
        url_encode(api_key),
        url_encode(&video.title),
        kind
    );
    if let Some(y) = video.year {
        url.push_str(&format!("&year={y}"));
    }
    if let Some(s) = video.season {
        url.push_str(&format!("&season_number={s}"));
    }
    if let Some(e) = video.episode {
        url.push_str(&format!("&episode_number={e}"));
    }
    url.push_str(&format!(
        "&languages={}&subs_per_page=30&releases=1",
        url_encode(&lang_param)
    ));

    let resp = get_with_retry(&url, &[("Accept", "application/json")], cancel, ep.allow_local_http)?;
    if resp.status == 404 {
        return Ok(Vec::new());
    }
    let val: Value = serde_json::from_slice(&resp.body)
        .map_err(|_| "Unexpected response from the subtitle service.".to_string())?;
    parse_subdl_response(&val, video, langs)
}

fn parse_subdl_response(
    val: &Value,
    video: &ReleaseInfo,
    requested_langs: &[String],
) -> Result<Vec<RawHit>, String> {
    if val.get("status").and_then(Value::as_bool) == Some(false) {
        return Err("The subtitle service could not complete the search.".to_string());
    }
    let Some(subs) = val.get("subtitles").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };

    let mut out = Vec::new();
    for item in subs {
        let Some(url_str) = item
            .get("url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };

        // Filter explicit episode/season mismatches (episode == 0 indicates a season pack).
        if let Some(vs) = video.season {
            if let Some(cs) = value_as_u16(item.get("season")) {
                if cs > 0 && cs != vs {
                    continue;
                }
            }
        }
        if let Some(ve) = video.episode {
            if let Some(ce) = value_as_u16(item.get("episode")) {
                if ce > 0 && ce != ve {
                    continue;
                }
            }
        }

        let mut names = Vec::new();
        if let Some(arr) = item.get("releases").and_then(Value::as_array) {
            for r in arr {
                if let Some(s) = r.as_str() {
                    push_non_empty(&mut names, s);
                }
            }
        }
        if let Some(s) = item.get("release_name").and_then(Value::as_str) {
            push_non_empty(&mut names, s);
        }
        if let Some(s) = item.get("name").and_then(Value::as_str) {
            push_non_empty(&mut names, s);
        }
        if names.is_empty() {
            continue;
        }

        let raw_lang = item
            .get("lang")
            .and_then(Value::as_str)
            .or_else(|| item.get("language").and_then(Value::as_str))
            .unwrap_or("");
        let mut lang = normalize_iso_lang(raw_lang);
        if lang.is_empty() {
            if requested_langs.len() == 1 {
                lang = requested_langs[0].clone();
            } else {
                continue;
            }
        }

        let hi = value_as_bool(item.get("hi").or_else(|| item.get("hearing_impaired")));
        let downloads = value_as_u32(
            item.get("downloads")
                .or_else(|| item.get("download_count")),
        );

        out.push(RawHit {
            provider: ProviderKind::SubDL,
            lang,
            release_names: names,
            hearing_impaired: hi,
            downloads,
            download_ref: url_str.to_string(),
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Scoring, deduplication and per-language balancing
// ---------------------------------------------------------------------------

fn rank_dedupe_balance(
    video: &ReleaseInfo,
    raw_hits: Vec<RawHit>,
    chosen_langs: &[String],
) -> Vec<HitRecord> {
    let mut scored: Vec<HitRecord> = Vec::with_capacity(raw_hits.len());
    for raw in raw_hits {
        let Some((kind, score, best_idx)) = score_release(video, &raw.release_names) else {
            continue;
        };
        let release = raw
            .release_names
            .get(best_idx)
            .or_else(|| raw.release_names.first())
            .cloned()
            .unwrap_or_default();
        let match_u8 = match kind {
            MatchKind::ExactRelease => 0,
            MatchKind::SameQuality => 1,
            MatchKind::TitleOnly => 2,
        };
        scored.push(HitRecord {
            view: HitView {
                release,
                lang: raw.lang,
                match_kind: match_u8,
                provider: raw.provider.display_name().to_string(),
                hearing_impaired: raw.hearing_impaired,
                downloads: raw.downloads,
            },
            provider_kind: raw.provider,
            download_ref: raw.download_ref,
            match_kind: kind,
            score,
        });
    }

    sort_hits(&mut scored);

    // Dedupe: drop identical provider refs and identical (lang, normalized release, hi).
    let mut seen_ref = HashSet::new();
    let mut seen_rel = HashSet::new();
    let mut deduped = Vec::with_capacity(scored.len());
    for h in scored {
        if !seen_ref.insert((h.provider_kind, h.download_ref.clone())) {
            continue;
        }
        let rel_key = normalize_release_key(&h.view.release);
        if !rel_key.is_empty()
            && !seen_rel.insert((h.view.lang.clone(), rel_key, h.view.hearing_impaired))
        {
            continue;
        }
        deduped.push(h);
    }

    if deduped.len() <= MAX_TOTAL_HITS {
        return deduped;
    }

    // Balance: every chosen language keeps at least its 15 best (or fair share if >4 langs), max 60.
    let lang_count = chosen_langs.len().max(1);
    let quota = (MAX_TOTAL_HITS / lang_count).min(MIN_PER_LANG).max(1);
    let mut picked = vec![false; deduped.len()];
    let mut picked_count = 0usize;

    for lang in chosen_langs {
        let mut taken = 0usize;
        for (i, h) in deduped.iter().enumerate() {
            if taken >= quota || picked_count >= MAX_TOTAL_HITS {
                break;
            }
            if !picked[i] && h.view.lang.eq_ignore_ascii_case(lang) {
                picked[i] = true;
                taken += 1;
                picked_count += 1;
            }
        }
    }

    for (i, _) in deduped.iter().enumerate() {
        if picked_count >= MAX_TOTAL_HITS {
            break;
        }
        if !picked[i] {
            picked[i] = true;
            picked_count += 1;
        }
    }

    let mut out: Vec<HitRecord> = deduped
        .into_iter()
        .enumerate()
        .filter_map(|(i, h)| picked[i].then_some(h))
        .collect();
    sort_hits(&mut out);
    out
}

fn sort_hits(hits: &mut [HitRecord]) {
    hits.sort_by(|a, b| {
        a.match_kind
            .cmp(&b.match_kind)
            .then_with(|| b.score.total_cmp(&a.score))
            .then_with(|| b.view.downloads.unwrap_or(0).cmp(&a.view.downloads.unwrap_or(0)))
    });
}

// ---------------------------------------------------------------------------
// Archive extraction & non-overwriting save
// ---------------------------------------------------------------------------

/// Pick the best subtitle entry from a downloaded ZIP (or plain subtitle payload).
pub fn extract_best_subtitle(
    archive_bytes: &[u8],
    video: &ReleaseInfo,
) -> Result<(String, Vec<u8>), String> {
    if let Ok(entries) = read_zip(archive_bytes) {
        return pick_subtitle_from_entries(entries, video);
    }
    // Fallback if a provider/server sent an uncompressed subtitle file directly.
    if parse_sub(archive_bytes).is_ok() {
        let head = &archive_bytes[..archive_bytes.len().min(512)];
        let ext = if head.windows(13).any(|w| w.eq_ignore_ascii_case(b"[script info]")) {
            "ass"
        } else if head.starts_with(b"WEBVTT") || head.starts_with(b"\xEF\xBB\xBFWEBVTT") {
            "vtt"
        } else {
            "srt"
        };
        return Ok((ext.to_string(), archive_bytes.to_vec()));
    }
    Err("The downloaded subtitle archive could not be read.".to_string())
}

pub fn pick_subtitle_from_entries(
    entries: Vec<(String, Vec<u8>)>,
    video: &ReleaseInfo,
) -> Result<(String, Vec<u8>), String> {
    let mut best: Option<((u8, u8, u8, i32, usize), String, Vec<u8>)> = None;

    for (name, data) in entries {
        if data.is_empty() {
            continue;
        }
        let norm_name = name.replace('\\', "/");
        if norm_name.starts_with("__MACOSX/")
            || norm_name
                .rsplit('/')
                .next()
                .map(|f| f.starts_with("._"))
                .unwrap_or(false)
        {
            continue;
        }
        let path = Path::new(&norm_name);
        let Some(ext_raw) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        let ext = ext_raw.to_ascii_lowercase();
        let ext_rank: u8 = match ext.as_str() {
            "srt" => 4,
            "ass" => 3,
            "ssa" => 2,
            "vtt" => 1,
            _ => continue,
        };

        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let entry_rel = parse_release(&stem);

        // For season packs, matching SxxEyy dominates everything else.
        let ep_tier: u8 = match (video.season, video.episode) {
            (Some(vs), Some(ve)) => match (entry_rel.season, entry_rel.episode) {
                (Some(es), Some(ee)) if es == vs && ee == ve => 2,
                (Some(_), Some(_)) => 0,
                _ => 1,
            },
            _ => 1,
        };

        let (kind_rank, score_scaled) = match score_release(video, &[stem]) {
            Some((k, s, _)) => {
                let kr = match k {
                    MatchKind::ExactRelease => 3,
                    MatchKind::SameQuality => 2,
                    MatchKind::TitleOnly => 1,
                };
                (kr, (s * 1000.0).round() as i32)
            }
            None => (0, 0),
        };
        let depth_inv = usize::MAX - norm_name.matches('/').count();
        let key = (ep_tier, ext_rank, kind_rank, score_scaled, depth_inv);

        if best.as_ref().map(|b| key > b.0).unwrap_or(true) {
            best = Some((key, ext, data));
        }
    }

    best.map(|(_, ext, data)| (ext, data))
        .ok_or_else(|| "No subtitle file was found in the download.".to_string())
}

/// Save subtitle bytes next to `video_path` as `<stem>.<lang>.<ext>` (never overwriting; appends `.2`, `.3`).
/// Falls back to `<data_dir>/subs/` if the video folder is not writable.
pub fn save_subtitle_file(
    video_path: &Path,
    data_dir: &Path,
    lang: &str,
    ext: &str,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    let stem = video_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("subtitle");
    let clean_lang = lang.trim().to_ascii_lowercase();
    let clean_ext = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    let clean_ext = if clean_ext.is_empty() { "srt" } else { clean_ext.as_str() };

    if let Some(parent) = video_path.parent() {
        if !parent.as_os_str().is_empty() {
            if let Ok(saved) = try_save_unique(parent, stem, &clean_lang, clean_ext, bytes) {
                return Ok(saved);
            }
        }
    }

    let fallback_dir = data_dir.join("subs");
    fs::create_dir_all(&fallback_dir)
        .map_err(|_| "Could not save the downloaded subtitle.".to_string())?;
    try_save_unique(&fallback_dir, stem, &clean_lang, clean_ext, bytes)
        .map_err(|_| "Could not save the downloaded subtitle.".to_string())
}

fn try_save_unique(
    dir: &Path,
    stem: &str,
    lang: &str,
    ext: &str,
    bytes: &[u8],
) -> std::io::Result<PathBuf> {
    for n in 1u32..1000 {
        let name = match (lang.is_empty(), n) {
            (true, 1) => format!("{stem}.{ext}"),
            (true, k) => format!("{stem}.{k}.{ext}"),
            (false, 1) => format!("{stem}.{lang}.{ext}"),
            (false, k) => format!("{stem}.{lang}.{k}.{ext}"),
        };
        let path = dir.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => {
                f.write_all(bytes)?;
                f.sync_all()?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "too many existing subtitle files",
    ))
}

// ---------------------------------------------------------------------------
// Defensive JSON & title matching helpers
// ---------------------------------------------------------------------------

fn value_as_id(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_string())
        }
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn value_as_u16(v: Option<&Value>) -> Option<u16> {
    match v? {
        Value::Number(n) => n.as_u64().and_then(|x| u16::try_from(x).ok()),
        Value::String(s) => s.trim().parse::<u16>().ok(),
        _ => None,
    }
}

fn value_as_u32(v: Option<&Value>) -> Option<u32> {
    match v? {
        Value::Number(n) => n.as_u64().and_then(|x| u32::try_from(x).ok()),
        Value::String(s) => s.trim().parse::<u32>().ok(),
        _ => None,
    }
}

fn value_as_bool(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        Some(Value::String(s)) => matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "1" | "yes"),
        _ => false,
    }
}

fn push_non_empty(out: &mut Vec<String>, s: &str) {
    let t = s.trim();
    if !t.is_empty() && !out.iter().any(|x| x.eq_ignore_ascii_case(t)) {
        out.push(t.to_string());
    }
}

fn normalize_title(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = true;
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_string()
}

fn title_match_score(want_norm: &str, cand_raw: &str) -> u8 {
    let cand = normalize_title(cand_raw);
    if cand.is_empty() {
        return 0;
    }
    if cand == want_norm {
        return 3;
    }
    let w_words: Vec<&str> = want_norm.split_whitespace().collect();
    let c_words: Vec<&str> = cand.split_whitespace().collect();
    if w_words.is_empty() || c_words.is_empty() {
        return 0;
    }
    let common = w_words.iter().filter(|w| c_words.contains(w)).count();
    let dice = (2 * common) as f32 / (w_words.len() + c_words.len()) as f32;
    if dice >= 0.75 {
        2
    } else if dice >= 0.5 || cand.contains(want_norm) || want_norm.contains(&cand) {
        1
    } else {
        0
    }
}

fn normalize_release_key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::AtomicU64;

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!("rvp_prov_{tag}_{}_{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn subsource_movie_picker_respects_title_and_year() {
        let val = json!({
            "data": [
                {"movieId": 10, "title": "Dune", "releaseYear": 1984},
                {"movieId": 20, "title": "Dune: Part One", "alternateTitle": "Dune", "releaseYear": 2021},
                {"movieId": 30, "title": "Dune: Part Two", "releaseYear": 2024}
            ]
        });
        let vid = parse_release("Dune.2021.1080p.WEB-DL.x264-EVO");
        assert_eq!(pick_subsource_movie(&val, &vid).as_deref(), Some("20"));

        let old = parse_release("Dune.1984.BluRay");
        assert_eq!(pick_subsource_movie(&val, &old).as_deref(), Some("10"));

        let missing = parse_release("Dune.1999.BluRay");
        assert_eq!(pick_subsource_movie(&val, &missing), None);
    }

    #[test]
    fn parses_subsource_and_subdl_defensively() {
        let ss = json!({
            "success": true,
            "data": [
                {"subtitleId": 101, "language": "farsi_persian", "releaseInfo": "Dune.2021.1080p.WEB-DL-EVO", "hearingImpaired": false, "downloads": 500},
                {"subtitleId": "102", "language": "farsi_persian", "releaseInfo": ["Dune.2021.720p.WEBRip", "Dune.2021.1080p.WEBRip"], "commentary": true},
                {"subtitleId": 103, "language": "english", "releaseInfo": ["Dune.2021.BluRay"], "hearingImpaired": 1}
            ]
        });
        let mut raw = Vec::new();
        parse_subsource_subtitles(&ss, "fa", &mut raw);
        assert_eq!(raw.len(), 2); // commentary skipped
        assert_eq!(raw[0].download_ref, "101");
        assert_eq!(raw[0].lang, "fa");
        assert_eq!(raw[0].downloads, Some(500));
        assert!(raw[1].hearing_impaired);

        let sd = json!({
            "status": true,
            "subtitles": [
                {"release_name": "Show.S01E02.1080p.WEB-DL", "url": "/subtitle/a.zip", "lang": "FA", "hi": false, "season": 1, "episode": 2, "releases": ["Show.S01E02.1080p.WEB-DL"]},
                {"release_name": "Show.S01E03.1080p.WEB-DL", "url": "/subtitle/b.zip", "lang": "FA", "season": 1, "episode": 3},
                {"name": "Show.S01.Pack.WEB-DL", "url": "/subtitle/c.zip", "language": "english", "hi": 1, "season": 1, "episode": 0}
            ]
        });
        let ep = parse_release("Show.S01E02.1080p.WEB-DL-NTb");
        let parsed = parse_subdl_response(&sd, &ep, &["fa".into(), "en".into()]).unwrap();
        assert_eq!(parsed.len(), 2); // ep 3 filtered out, season pack (ep 0) kept
        assert_eq!(parsed[0].lang, "fa");
        assert_eq!(parsed[1].lang, "en");
        assert!(parsed[1].hearing_impaired);
    }

    #[test]
    fn balances_at_least_15_per_language_and_caps_at_60() {
        let vid = parse_release("Movie.2023.1080p.WEB-DL-GRP");
        let mut raw = Vec::new();
        for i in 0..70 {
            raw.push(RawHit {
                provider: ProviderKind::SubSource,
                lang: "en".into(),
                release_names: vec![format!("Movie.2023.1080p.WEB-DL-GRP.{i}")],
                hearing_impaired: false,
                downloads: Some(1000 - i),
                download_ref: format!("en_{i}"),
            });
        }
        for i in 0..20 {
            raw.push(RawHit {
                provider: ProviderKind::SubDL,
                lang: "fa".into(),
                release_names: vec![format!("Movie.2023.BluRay-OTHER.{i}")],
                hearing_impaired: false,
                downloads: Some(50 - i),
                download_ref: format!("/fa_{i}.zip"),
            });
        }
        // Duplicate of en_0 from other provider should dedupe
        raw.push(RawHit {
            provider: ProviderKind::SubDL,
            lang: "en".into(),
            release_names: vec!["Movie.2023.1080p.WEB-DL-GRP.0".into()],
            hearing_impaired: false,
            downloads: Some(10),
            download_ref: "/dup.zip".into(),
        });

        let kept = rank_dedupe_balance(&vid, raw, &["fa".into(), "en".into()]);
        assert_eq!(kept.len(), 60);
        let fa_count = kept.iter().filter(|h| h.view.lang == "fa").count();
        let en_count = kept.iter().filter(|h| h.view.lang == "en").count();
        assert_eq!(fa_count, 15);
        assert_eq!(en_count, 45);
    }

    #[test]
    fn zip_picker_prefers_episode_then_extension() {
        let vid = parse_release("Show.S02E05.1080p.WEB-DL");
        let entries = vec![
            ("__MACOSX/._Show.S02E05.srt".into(), b"junk".to_vec()),
            ("Show.S02E01.srt".into(), b"ep1".to_vec()),
            ("Show.S02E05.vtt".into(), b"ep5_vtt".to_vec()),
            ("Show.S02E05.srt".into(), b"ep5_srt".to_vec()),
        ];
        let (ext, data) = pick_subtitle_from_entries(entries, &vid).unwrap();
        assert_eq!(ext, "srt");
        assert_eq!(data, b"ep5_srt");

        let movie = parse_release("Film.2022.1080p.BluRay");
        let entries2 = vec![
            ("Film.2022.vtt".into(), b"vtt".to_vec()),
            ("Film.2022.ssa".into(), b"ssa".to_vec()),
            ("Film.2022.ass".into(), b"ass".to_vec()),
        ];
        let (ext2, data2) = pick_subtitle_from_entries(entries2, &movie).unwrap();
        assert_eq!(ext2, "ass");
        assert_eq!(data2, b"ass");
    }

    #[test]
    fn save_subtitle_never_overwrites_existing() {
        let dir = temp_dir("save");
        let data_dir = dir.join("data");
        let vid = dir.join("My.Movie.mkv");
        fs::write(&vid, b"").unwrap();

        let p1 = save_subtitle_file(&vid, &data_dir, "fa", "srt", b"one").unwrap();
        let p2 = save_subtitle_file(&vid, &data_dir, "fa", "srt", b"two").unwrap();
        let p3 = save_subtitle_file(&vid, &data_dir, "fa", "srt", b"three").unwrap();

        assert_eq!(p1.file_name().unwrap(), "My.Movie.fa.srt");
        assert_eq!(p2.file_name().unwrap(), "My.Movie.fa.2.srt");
        assert_eq!(p3.file_name().unwrap(), "My.Movie.fa.3.srt");
        assert_eq!(fs::read(&p1).unwrap(), b"one");
        assert_eq!(fs::read(&p2).unwrap(), b"two");
        assert_eq!(fs::read(&p3).unwrap(), b"three");

        let _ = fs::remove_dir_all(&dir);
    }
}
