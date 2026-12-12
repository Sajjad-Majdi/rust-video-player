//! Online subtitles: search, ranking, balancing, download and zip selection.
//! SubDL and subf2m are asked through our own small web service (`Source Code/worker`), which holds the SubDL key.
//! SubSource is asked directly and only when its key is present.

use std::collections::HashSet;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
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
const SERVICE_HOST: &str = "https://rvp-subs.ource--ode.workers.dev";
const SUBDL_DL_HOST: &str = "https://dl.subdl.com";
const SUBF2M_HOST: &str = "https://subf2m.co";
/// The service takes this many languages in one question.
const SERVICE_LANGS: usize = 4;
/// Slow lines are common where this is used. A line that stands still ends much earlier, and both can be left at any time.
const SEARCH_TIMEOUT: Duration = Duration::from_secs(45);
/// The service can be quiet this long while it waits for the sources.
const SERVICE_WAIT_MS: i32 = 25_000;
const FILE_TIMEOUT: Duration = Duration::from_secs(120);

const MAX_TOTAL_HITS: usize = 60;
const MIN_PER_LANG: usize = 15;
const MAX_RETRY_WAIT_SECS: u64 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProviderKind {
    SubSource,
    SubDL,
    Subf2m,
}

impl ProviderKind {
    pub fn display_name(self) -> &'static str {
        match self {
            ProviderKind::SubSource => "SubSource",
            ProviderKind::SubDL => "SubDL",
            ProviderKind::Subf2m => "Subf2m",
        }
    }
}

/// Download target stored alongside each `HitView` in the search result list.
#[derive(Debug, Clone)]
pub struct HitRecord {
    pub view: HitView,
    pub provider_kind: ProviderKind,
    /// SubSource subtitleId, SubDL file numbers (`1-2`) or subf2m page (`film/language/3`).
    pub download_ref: String,
    pub match_kind: MatchKind,
    pub score: f32,
    /// Translated by a machine: listed after everything people made in that language.
    pub auto: bool,
    /// The same subtitle in the other source.
    pub alt: Option<(ProviderKind, String)>,
}

#[derive(Debug, Clone)]
pub struct SearchOutcome {
    pub hits: Vec<HitRecord>,
    pub notes: Vec<String>,
    /// Languages that are still searched.
    pub pending: Vec<String>,
}

/// Everything the sources have said so far.
struct Found {
    raw: Vec<RawHit>,
    notes: Vec<String>,
    pending: Vec<String>,
}

impl Found {
    /// SubDL took many subtitles over from the older site and kept their number (`1541696-2315430` is 2315430 there):
    /// such a pair is one result with two places to get it from.
    fn add(&mut self, list: Vec<RawHit>) {
        for hit in list {
            let number = |h: &RawHit| match h.provider {
                ProviderKind::SubDL => h.download_ref.split('-').nth(1).map(str::to_string),
                ProviderKind::Subf2m => h.download_ref.rsplit('/').next().map(str::to_string),
                ProviderKind::SubSource => None,
            };
            let n = number(&hit);
            let twin = self.raw.iter_mut().find(|o| n.is_some() && o.provider != hit.provider && o.lang == hit.lang && number(o) == n);
            match twin {
                Some(o) => {
                    o.hearing_impaired |= hit.hearing_impaired;
                    o.covers |= hit.covers;
                    hit.release_names.iter().for_each(|s| push_non_empty(&mut o.release_names, s));
                    o.alt = Some((hit.provider, hit.download_ref));
                }
                None => self.raw.push(hit),
            }
        }
    }

    fn note(&mut self, n: String) {
        if !self.notes.contains(&n) {
            self.notes.push(n);
        }
    }

    fn outcome(&self, video: &ReleaseInfo, langs: &[String]) -> SearchOutcome {
        SearchOutcome { hits: rank_dedupe_balance(video, self.raw.clone(), langs), notes: self.notes.clone(), pending: self.pending.clone() }
    }
}

#[derive(Debug, Clone)]
struct RawHit {
    provider: ProviderKind,
    lang: String,
    release_names: Vec<String>,
    hearing_impaired: bool,
    downloads: Option<u32>,
    download_ref: String,
    auto: bool,
    /// The service says it holds the wanted episode (a pack like `E01-E08`), whatever the names tell.
    covers: bool,
    alt: Option<(ProviderKind, String)>,
}

#[derive(Debug, Clone)]
struct Endpoints {
    subsource: String,
    service: String,
    subdl_dl: String,
    subf2m: String,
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
                        service: base.to_string(),
                        subdl_dl: base.to_string(),
                        subf2m: base.to_string(),
                        allow_local_http: base.starts_with("http://"),
                    };
                }
            }
        }
        Self {
            subsource: SUBSOURCE_HOST.to_string(),
            service: SERVICE_HOST.to_string(),
            subdl_dl: SUBDL_DL_HOST.to_string(),
            subf2m: SUBF2M_HOST.to_string(),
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

/// Search all sources at once. `on_update` gets the ranked list each time something new arrives; the last state is returned.
pub fn search_all(
    video: &ReleaseInfo,
    langs: &[String],
    keys: &ProviderKeys,
    cancel: &AtomicBool,
    on_update: &(dyn Fn(SearchOutcome) + Sync),
) -> Result<SearchOutcome, String> {
    if video.title.trim().is_empty() {
        return Err("Could not tell the title of this video.".to_string());
    }
    let langs = normalize_langs(langs);
    let ep = Endpoints::from_env();
    let found = Mutex::new(Found { raw: Vec::new(), notes: Vec::new(), pending: langs.clone() });
    let lock = || found.lock().unwrap_or_else(|p| p.into_inner());
    let tell = |f: &dyn Fn(&mut Found)| {
        let out = {
            let mut g = lock();
            f(&mut g);
            g.outcome(video, &langs)
        };
        if !cancel.load(Ordering::Relaxed) {
            on_update(out);
        }
    };

    let results: Vec<Result<(), String>> = thread::scope(|s| {
        let (ep, langs, tell) = (&ep, &langs, &tell);
        let mut jobs: Vec<_> = langs.chunks(SERVICE_LANGS).map(|part| s.spawn(move || search_service(video, part, ep, cancel, tell))).collect();
        if let Some(key) = keys.subsource.as_deref() {
            jobs.push(s.spawn(move || {
                let list = search_subsource(video, langs, key, ep, cancel)
                    .map_err(|m| format!("{}: {}", ProviderKind::SubSource.display_name(), m))?;
                tell(&|f| f.add(list.clone()));
                Ok(())
            }));
        }
        jobs.into_iter().map(|h| h.join().unwrap_or_else(|_| Err("Search failed.".into()))).collect()
    });

    if cancel.load(Ordering::Relaxed) {
        return Err("Canceled.".to_string());
    }
    let mut g = lock();
    g.pending.clear();
    let failed: Vec<String> = results.into_iter().filter_map(Result::err).collect();
    if g.raw.is_empty() {
        if let Some(m) = failed.first() {
            return Err(m.clone());
        }
    }
    failed.into_iter().for_each(|m| g.note(m));
    Ok(g.outcome(video, &langs))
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
            let resp = get_with_retry(&url, &[("X-API-Key", key)], cancel, ep.allow_local_http, FILE_TIMEOUT)?;
            resp.body
        }
        ProviderKind::SubDL | ProviderKind::Subf2m => first_archive(&archive_urls(hit, &ep), cancel, ep.allow_local_http)?,
    };

    if cancel.load(Ordering::Relaxed) {
        return Err("Canceled.".to_string());
    }

    let (ext, sub_bytes) = extract_best_subtitle(&bytes, video_release)?;
    save_subtitle_file(video_path, data_dir, &hit.view.lang, &ext, &sub_bytes)
}

/// Where a result can be had, best first. SubDL counts free downloads per PC, so this PC asks it itself; the older
/// files need the key there, so they come from the other site, and only then through the service with the key.
fn archive_urls(hit: &HitRecord, ep: &Endpoints) -> Vec<String> {
    let mut urls = Vec::new();
    let mut last = Vec::new();
    for (kind, r) in std::iter::once((hit.provider_kind, &hit.download_ref)).chain(hit.alt.iter().map(|a| (a.0, &a.1))) {
        match kind {
            ProviderKind::SubDL => {
                urls.push(format!("{}/subtitle/{r}.zip", ep.subdl_dl));
                last.push(format!("{}/v1/file/subdl/{r}", ep.service));
            }
            ProviderKind::Subf2m => {
                urls.push(format!("{}/v1/file/subf2m/{r}", ep.service));
                last.insert(0, format!("{}/subtitles/{r}/download", ep.subf2m));
            }
            ProviderKind::SubSource => {}
        }
    }
    urls.append(&mut last);
    urls
}

/// The first address that really gives an archive.
fn first_archive(urls: &[String], cancel: &AtomicBool, allow_local_http: bool) -> Result<Vec<u8>, String> {
    let mut err = String::new();
    for url in urls {
        match get_with_retry(url, &[], cancel, allow_local_http, FILE_TIMEOUT) {
            Ok(r) if r.status == 200 && r.body.starts_with(b"PK") => return Ok(r.body),
            Ok(_) => err = "The subtitle could not be downloaded.".to_string(),
            Err(e) => err = e,
        }
        if cancel.load(Ordering::Relaxed) {
            return Err("Canceled.".to_string());
        }
    }
    Err(err)
}

/// HTTP GET with a single retry on a dropped connection or 429 (max 5 s wait) and user-friendly error messages.
fn get_with_retry(
    url: &str,
    headers: &[(&str, &str)],
    cancel: &AtomicBool,
    allow_local_http: bool,
    total: Duration,
) -> Result<HttpResponse, String> {
    for attempt in 0..2 {
        let resp = match net::get(url, headers, cancel, allow_local_http, total) {
            Ok(r) => r,
            // A line that drops now and then: one more try.
            Err(NetError::Connection) if attempt == 0 && sleep_cancelable(Duration::from_millis(600), cancel) => continue,
            Err(e) => return Err(e.user_message().to_string()),
        };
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
    let resp = get_with_retry(&search_url, &headers, cancel, ep.allow_local_http, SEARCH_TIMEOUT)?;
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
        let sub_resp = get_with_retry(&sub_url, &headers, cancel, ep.allow_local_http, SEARCH_TIMEOUT)?;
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
            auto: false,
            covers: false,
                alt: None,
        });
    }
}

// ---------------------------------------------------------------------------
// SubDL and subf2m, through our service
// ---------------------------------------------------------------------------

fn service_search_url(video: &ReleaseInfo, langs: &[String], base: &str) -> String {
    let title: String = video.title.chars().take(120).collect();
    let mut url = format!("{base}/v2/search?t={}", url_encode(title.trim()));
    for (k, v) in [("y", video.year), ("s", video.season), ("e", video.episode.filter(|_| video.season.is_some()))] {
        if let Some(v) = v {
            url.push_str(&format!("&{k}={v}"));
        }
    }
    url.push_str(&format!("&l={}", langs.join(",")));
    url
}

/// Asks the service for some languages and hands every line of its answer on as soon as it is here.
fn search_service(
    video: &ReleaseInfo,
    langs: &[String],
    ep: &Endpoints,
    cancel: &AtomicBool,
    tell: &(dyn Fn(&dyn Fn(&mut Found)) + Sync),
) -> Result<(), String> {
    let url = service_search_url(video, langs, &ep.service);
    for attempt in 0..2 {
        let mut buf: Vec<u8> = Vec::new();
        let (mut lines, mut end, mut error) = (0, false, None);
        let res = net::get_stream(&url, &[], cancel, ep.allow_local_http, true, net::MAX_BODY_BYTES as u64, SEARCH_TIMEOUT, SERVICE_WAIT_MS, |chunk, _, _| {
            buf.extend_from_slice(chunk);
            while let Some(i) = buf.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = buf.drain(..=i).collect();
                let Ok(val) = serde_json::from_slice::<Value>(&line) else { continue };
                lines += 1;
                end |= val.get("end").is_some();
                if val.get("error").is_some() {
                    error = Some("The subtitle service could not complete the search.".to_string());
                }
                let (hits, note, done) = parse_service_line(&val);
                if !hits.is_empty() || note.is_some() || done.is_some() {
                    tell(&|f| {
                        f.add(hits.clone());
                        note.iter().for_each(|n| f.note(n.clone()));
                        f.pending.retain(|l| Some(l) != done.as_ref());
                    });
                }
            }
            Ok(())
        });
        let again = attempt == 0 && lines == 0;
        match res {
            Ok(r) if r.status == 429 => return Err("Too many requests. Please wait a moment and try again.".to_string()),
            Ok(r) if r.status != 200 => return Err("The subtitle service is temporarily unavailable.".to_string()),
            Ok(_) => return error.map(Err).unwrap_or(if end { Ok(()) } else { Err("Unexpected response from the subtitle service.".to_string()) }),
            // A line that drops now and then: one more try.
            Err(NetError::Connection) if again && sleep_cancelable(Duration::from_millis(600), cancel) => {}
            Err(e) => return Err(e.user_message().to_string()),
        }
    }
    Err("Could not reach the subtitle service.".to_string())
}

/// One line of the answer: results, a remark about a source, or a language that is finished.
fn parse_service_line(val: &Value) -> (Vec<RawHit>, Option<String>, Option<String>) {
    let kind_of = |v: &Value| match v.get("src").and_then(Value::as_str) {
        Some("subdl") => Some(ProviderKind::SubDL),
        Some("subf2m") => Some(ProviderKind::Subf2m),
        _ => None,
    };
    let mut out = Vec::new();
    for item in val.get("subs").and_then(Value::as_array).into_iter().flatten() {
        // A source this version does not know is left out.
        let Some(provider) = kind_of(item) else { continue };
        let Some(id) = item.get("id").and_then(Value::as_str).filter(|id| safe_ref(id)) else { continue };
        let lang = normalize_iso_lang(item.get("lang").and_then(Value::as_str).unwrap_or(""));
        let mut names = Vec::new();
        for n in item.get("names").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
            push_non_empty(&mut names, n);
        }
        if lang.is_empty() || names.is_empty() {
            continue;
        }
        out.push(RawHit {
            provider,
            lang,
            release_names: names,
            hearing_impaired: value_as_bool(item.get("hi")),
            downloads: value_as_u32(item.get("downloads")),
            download_ref: id.to_string(),
            auto: value_as_bool(item.get("auto")),
            covers: item.get("ep").is_some_and(Value::is_array),
            alt: None,
        });
    }
    let note = val.get("note").and_then(|n| {
        let name = kind_of(n)?.display_name();
        Some(match n.get("code").and_then(Value::as_str) {
            Some("busy") => format!("{name} is busy, try again later."),
            _ => format!("{name} did not answer."),
        })
    });
    (out, note, val.get("done").and_then(Value::as_str).map(normalize_iso_lang))
}

/// The id goes into an address, so nothing but its own letters may be in it.
fn safe_ref(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && id.split('/').all(|p| !p.is_empty())
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'/'))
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
        let (kind, score, best_idx) = match score_release(video, &raw.release_names) {
            Some(s) => s,
            None if raw.covers => (MatchKind::TitleOnly, 0.0, 0),
            None => continue,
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
                key: format!("{:?}:{}", raw.provider, raw.download_ref),
                release,
                lang: raw.lang,
                match_kind: match_u8,
                provider: if raw.auto { format!("{} AI", raw.provider.display_name()) } else { raw.provider.display_name().to_string() },
                hearing_impaired: raw.hearing_impaired,
                downloads: raw.downloads,
            },
            provider_kind: raw.provider,
            download_ref: raw.download_ref,
            match_kind: kind,
            score,
            auto: raw.auto,
            alt: raw.alt,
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
        a.auto
            .cmp(&b.auto)
            .then_with(|| a.match_kind.cmp(&b.match_kind))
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
    fn parses_subsource_defensively() {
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

    }

    #[test]
    fn reads_the_lines_of_the_service() {
        let val = json!({"subs": [
            {"src": "subdl", "id": "11-22", "lang": "fa", "names": ["Show.S01E02.1080p.WEB-DL", "Show.S01E02.1080p.WEB-DL"], "hi": false, "auto": false, "ep": [2, 2]},
            {"src": "subdl", "id": "3-77", "lang": "fa", "names": ["Show.S01E01-E08.WEB-DL"], "hi": true, "auto": true, "ep": [1, 8]},
            {"src": "subf2m", "id": "show-first-season/farsi_persian/5", "lang": "fa", "names": ["Show.S01E03.1080p"], "ep": null},
            {"src": "subf2m", "id": "../../x?y=1", "lang": "fa", "names": ["bad"]},
            {"src": "later", "id": "1", "lang": "fa", "names": ["unknown source"]},
            {"src": "subdl", "id": "5-6", "lang": "", "names": ["no language"]}
        ]});
        let (raw, note, done) = parse_service_line(&val);
        assert_eq!(raw.iter().map(|r| r.download_ref.as_str()).collect::<Vec<_>>(), ["11-22", "3-77", "show-first-season/farsi_persian/5"]);
        assert_eq!(raw[0].release_names.len(), 1);
        assert!(note.is_none() && done.is_none());
        assert_eq!(parse_service_line(&json!({"note": {"src": "subf2m", "code": "busy"}})).1.unwrap(), "Subf2m is busy, try again later.");
        assert_eq!(parse_service_line(&json!({"note": {"src": "subdl", "code": "down"}})).1.unwrap(), "SubDL did not answer.");
        assert_eq!(parse_service_line(&json!({"done": "fa"})).2.as_deref(), Some("fa"));

        // The other site's number 77 is SubDL's 3-77: one result with both places.
        let mut f = Found { raw: Vec::new(), notes: Vec::new(), pending: vec!["fa".into()] };
        f.add(raw);
        f.add(parse_service_line(&json!({"subs": [{"src": "subf2m", "id": "show-first-season/farsi_persian/77", "lang": "fa", "names": ["Show.S01.Pack"]}]})).0);
        assert_eq!(f.raw.len(), 3);
        // Episode 3 goes, the pack that covers episode 2 stays and comes after the exact one.
        let hits = f.outcome(&parse_release("Show.S01E02.1080p.WEB-DL-NTb"), &["fa".into()]).hits;
        assert_eq!(hits.iter().map(|h| h.view.key.as_str()).collect::<Vec<_>>(), ["SubDL:11-22", "SubDL:3-77"]);
        assert_eq!(hits[1].view.provider, "SubDL AI");
        let ep = Endpoints { subsource: "a".into(), service: "S".into(), subdl_dl: "D".into(), subf2m: "F".into(), allow_local_http: false };
        assert_eq!(
            archive_urls(&hits[1], &ep),
            ["D/subtitle/3-77.zip", "S/v1/file/subf2m/show-first-season/farsi_persian/77", "F/subtitles/show-first-season/farsi_persian/77/download", "S/v1/file/subdl/3-77"]
        );
    }

    #[test]
    fn a_machine_translation_comes_last() {
        let vid = parse_release("Movie.2023.1080p.WEB-DL-GRP");
        let mk = |id: &str, name: &str, auto: bool| RawHit {
            provider: ProviderKind::SubDL,
            lang: "fa".into(),
            release_names: vec![name.into()],
            hearing_impaired: false,
            downloads: None,
            download_ref: id.into(),
            auto,
            covers: false,
                alt: None,
        };
        let hits = rank_dedupe_balance(&vid, vec![mk("1-1", "Movie.2023.1080p.WEB-DL", true), mk("2-2", "Movie.2023.720p.WEBRip.x265", false)], &["fa".into()]);
        assert_eq!(hits.last().unwrap().download_ref, "1-1");
    }

    #[test]
    fn builds_the_service_question() {
        let film = parse_release("Dune.Part.Two.2024.1080p.WEB-DL");
        assert_eq!(service_search_url(&film, &["fa".into(), "en".into()], "https://s"), "https://s/v2/search?t=Dune%20Part%20Two&y=2024&l=fa,en");
        let ep = parse_release("Breaking.Bad.S05E03.720p");
        assert_eq!(service_search_url(&ep, &["fa".into()], "https://s"), "https://s/v2/search?t=Breaking%20Bad&s=5&e=3&l=fa");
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
                auto: false,
                covers: false,
                alt: None,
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
                auto: false,
                covers: false,
                alt: None,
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
            auto: false,
            covers: false,
                alt: None,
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
