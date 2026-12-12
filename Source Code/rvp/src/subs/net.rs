//! Synchronous HTTPS GET via WinHTTP with system/env proxy, TLS 1.2+, gzip/deflate, redirects and hard limits.
//! Shared by online subtitles and built-in updates.

use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Networking::WinHttp::{
    WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_ACCESS_TYPE_NAMED_PROXY, WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_ADDREQ_FLAG_ADD,
    WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_DECOMPRESSION_FLAG_DEFLATE,
    WINHTTP_DECOMPRESSION_FLAG_GZIP, WINHTTP_FLAG_SECURE, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2,
    WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3, WINHTTP_OPEN_REQUEST_FLAGS, WINHTTP_OPTION_DECOMPRESSION,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS,
    WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP, WINHTTP_OPTION_SECURE_PROTOCOLS,
    WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_RETRY_AFTER,
    WINHTTP_QUERY_STATUS_CODE,
};

const USER_AGENT: &str = concat!("RustVideoPlayer/", env!("CARGO_PKG_VERSION"));
const CONNECT_TIMEOUT_MS: i32 = 8_000;
const SEND_TIMEOUT_MS: i32 = 10_000;
const RECV_TIMEOUT_MS: i32 = 15_000;
const TOTAL_TIMEOUT: Duration = Duration::from_secs(20);
pub const MAX_BODY_BYTES: usize = 30 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
    pub retry_after_secs: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct StreamResponse {
    pub status: u16,
    pub bytes_written: u64,
    #[allow(dead_code)]
    pub content_length: Option<u64>,
    pub retry_after_secs: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetError {
    Cancelled,
    Timeout,
    TooLarge,
    Connection,
    InvalidUrl,
    Io,
}

impl NetError {
    pub fn user_message(self) -> &'static str {
        match self {
            NetError::Cancelled => "Canceled.",
            NetError::Timeout => "The subtitle service took too long to respond.",
            NetError::TooLarge => "The subtitle download is too large.",
            NetError::Connection => "Could not reach the subtitle service.",
            NetError::InvalidUrl => "Could not reach the subtitle service.",
            NetError::Io => "Could not save the downloaded file.",
        }
    }
}

struct WinHttpHandle(*mut c_void);

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedUrl {
    https: bool,
    host: String,
    port: u16,
    path_and_query: String,
}

fn parse_url(url: &str, allow_local_http: bool) -> Option<ParsedUrl> {
    let (https, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if allow_local_http {
        (false, url.strip_prefix("http://")?)
    } else {
        return None;
    };

    let (authority, path_and_query) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if authority.is_empty() || authority.contains('@') {
        return None;
    }

    let (host, port) = if let Some((h, p)) = authority.rsplit_once(':') {
        if h.is_empty() {
            return None;
        }
        (h.to_string(), p.parse::<u16>().ok()?)
    } else {
        (authority.to_string(), if https { 443 } else { 80 })
    };

    if !https && !is_loopback_host(&host) {
        return None;
    }

    Some(ParsedUrl {
        https,
        host,
        port,
        path_and_query: path_and_query.to_string(),
    })
}

fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1"
}

fn env_proxy() -> Option<String> {
    let raw = ["HTTPS_PROXY", "https_proxy"]
        .iter()
        .find_map(|n| std::env::var(n).ok().filter(|v| !v.trim().is_empty()))?;
    let stripped = raw
        .trim()
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .trim_end_matches('/');
    let host_port = stripped.rsplit('@').next().unwrap_or(stripped).trim();
    (!host_port.is_empty()).then(|| host_port.to_string())
}

/// Percent-encode a query parameter value (UTF-8 bytes, RFC 3986 unreserved characters kept).
pub fn url_encode(s: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len() + 8);
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}

/// Perform a synchronous HTTP(S) GET request with WinHTTP, collecting the full body in memory.
/// `allow_local_http` permits `http://127.0.0.1` / `http://localhost` for offline tests only.
pub fn get(
    url: &str,
    headers: &[(&str, &str)],
    cancel: &AtomicBool,
    allow_local_http: bool,
) -> Result<HttpResponse, NetError> {
    let mut body = Vec::new();
    let resp = get_stream(
        url,
        headers,
        cancel,
        allow_local_http,
        false,
        MAX_BODY_BYTES as u64,
        TOTAL_TIMEOUT,
        RECV_TIMEOUT_MS,
        |chunk, _done, _total| {
            body.extend_from_slice(chunk);
            Ok(())
        },
    )?;
    Ok(HttpResponse {
        status: resp.status,
        body,
        retry_after_secs: resp.retry_after_secs,
    })
}

/// Perform a synchronous streaming HTTP(S) GET request with WinHTTP.
/// When `only_on_200` is true, non-200 responses return immediately without reading the body.
/// `on_chunk(bytes, done_after_chunk, content_length_or_0)` handles each chunk.
#[allow(clippy::too_many_arguments)]
pub fn get_stream<F>(
    url: &str,
    headers: &[(&str, &str)],
    cancel: &AtomicBool,
    allow_local_http: bool,
    only_on_200: bool,
    max_bytes: u64,
    total_timeout: Duration,
    recv_timeout_ms: i32,
    mut on_chunk: F,
) -> Result<StreamResponse, NetError>
where
    F: FnMut(&[u8], u64, u64) -> Result<(), NetError>,
{
    if cancel.load(Ordering::Relaxed) {
        return Err(NetError::Cancelled);
    }
    let parsed = parse_url(url, allow_local_http).ok_or(NetError::InvalidUrl)?;
    let started = Instant::now();

    let ua_w = to_wide_null(USER_AGENT);
    let proxy_w = if is_loopback_host(&parsed.host) {
        None
    } else {
        env_proxy().map(|p| to_wide_null(&p))
    };
    let session_raw = unsafe {
        if is_loopback_host(&parsed.host) {
            WinHttpOpen(
                PCWSTR(ua_w.as_ptr()),
                WINHTTP_ACCESS_TYPE_NO_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        } else if let Some(ref pw) = proxy_w {
            WinHttpOpen(
                PCWSTR(ua_w.as_ptr()),
                WINHTTP_ACCESS_TYPE_NAMED_PROXY,
                PCWSTR(pw.as_ptr()),
                PCWSTR::null(),
                0,
            )
        } else {
            WinHttpOpen(
                PCWSTR(ua_w.as_ptr()),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        }
    };
    if session_raw.is_null() {
        return Err(NetError::Connection);
    }
    let session = WinHttpHandle(session_raw);

    unsafe {
        let _ = WinHttpSetTimeouts(
            session.0,
            CONNECT_TIMEOUT_MS,
            CONNECT_TIMEOUT_MS,
            SEND_TIMEOUT_MS,
            recv_timeout_ms,
        );

        // Enforce TLS 1.2+; try TLS 1.2|1.3 first and fall back to TLS 1.2 if 1.3 flag is unsupported.
        let tls_both = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
        if WinHttpSetOption(
            Some(session.0),
            WINHTTP_OPTION_SECURE_PROTOCOLS,
            Some(&tls_both.to_ne_bytes()),
        )
        .is_err()
        {
            let tls12 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2;
            let _ = WinHttpSetOption(
                Some(session.0),
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                Some(&tls12.to_ne_bytes()),
            );
        }

        // Transparent gzip / deflate decompression.
        let decomp = WINHTTP_DECOMPRESSION_FLAG_GZIP | WINHTTP_DECOMPRESSION_FLAG_DEFLATE;
        let _ = WinHttpSetOption(
            Some(session.0),
            WINHTTP_OPTION_DECOMPRESSION,
            Some(&decomp.to_ne_bytes()),
        );

        // Follow redirects; disallow HTTPS -> HTTP downgrade unless in local test mode.
        let redir = if parsed.https {
            WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP
        } else {
            WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS
        };
        let _ = WinHttpSetOption(
            Some(session.0),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&redir.to_ne_bytes()),
        );
    }

    let host_w = to_wide_null(&parsed.host);
    let conn_raw = unsafe { WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), parsed.port, 0) };
    if conn_raw.is_null() {
        return Err(NetError::Connection);
    }
    let conn = WinHttpHandle(conn_raw);

    let verb_w = to_wide_null("GET");
    let path_w = to_wide_null(&parsed.path_and_query);
    let flags = if parsed.https {
        WINHTTP_FLAG_SECURE
    } else {
        WINHTTP_OPEN_REQUEST_FLAGS(0)
    };
    let req_raw = unsafe {
        WinHttpOpenRequest(
            conn.0,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            ptr::null(),
            flags,
        )
    };
    if req_raw.is_null() {
        return Err(NetError::Connection);
    }
    let req = WinHttpHandle(req_raw);

    for &(k, v) in headers {
        let line: Vec<u16> = OsStr::new(&format!("{k}: {v}\r\n"))
            .encode_wide()
            .collect();
        unsafe {
            let _ = WinHttpAddRequestHeaders(
                req.0,
                &line,
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            );
        }
    }

    if cancel.load(Ordering::Relaxed) {
        return Err(NetError::Cancelled);
    }

    if unsafe { WinHttpSendRequest(req.0, None, None, 0, 0, 0) }.is_err() {
        return Err(map_elapsed_err(started));
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(NetError::Cancelled);
    }
    if unsafe { WinHttpReceiveResponse(req.0, ptr::null_mut()) }.is_err() {
        return Err(map_elapsed_err(started));
    }

    let status = query_status_code(req.0).ok_or(NetError::Connection)?;
    let retry_after_secs = query_retry_after(req.0);
    let content_length = query_content_length(req.0);

    if only_on_200 && status != 200 {
        return Ok(StreamResponse {
            status,
            bytes_written: 0,
            content_length,
            retry_after_secs,
        });
    }

    if let Some(cl) = content_length {
        if cl > max_bytes {
            return Err(NetError::TooLarge);
        }
    }

    let total_hint = content_length.unwrap_or(0);
    let mut done = 0u64;
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(NetError::Cancelled);
        }
        if started.elapsed() >= total_timeout {
            return Err(NetError::Timeout);
        }

        let mut avail: u32 = 0;
        if unsafe { WinHttpQueryDataAvailable(req.0, &mut avail) }.is_err() {
            return Err(map_elapsed_err(started));
        }
        if avail == 0 {
            break;
        }

        let to_read = (avail as usize).min(chunk.len());
        if done.saturating_add(to_read as u64) > max_bytes {
            return Err(NetError::TooLarge);
        }

        let mut read: u32 = 0;
        if unsafe { WinHttpReadData(req.0, chunk.as_mut_ptr().cast(), to_read as u32, &mut read) }
            .is_err()
        {
            return Err(map_elapsed_err(started));
        }
        if read == 0 {
            break;
        }
        done = done.saturating_add(read as u64);
        if done > max_bytes {
            return Err(NetError::TooLarge);
        }
        on_chunk(&chunk[..read as usize], done, total_hint)?;
    }

    Ok(StreamResponse {
        status,
        bytes_written: done,
        content_length,
        retry_after_secs,
    })
}

fn map_elapsed_err(started: Instant) -> NetError {
    if started.elapsed() >= Duration::from_secs(7) {
        NetError::Timeout
    } else {
        NetError::Connection
    }
}

fn query_status_code(req: *mut c_void) -> Option<u16> {
    let mut status: u32 = 0;
    let mut len = std::mem::size_of::<u32>() as u32;
    let ok = unsafe {
        WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status as *mut u32).cast()),
            &mut len,
            ptr::null_mut(),
        )
    };
    ok.ok().map(|()| status as u16)
}

fn query_content_length(req: *mut c_void) -> Option<u64> {
    let mut buf = [0u16; 64];
    let mut len = (buf.len() * std::mem::size_of::<u16>()) as u32;
    let ok = unsafe {
        WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_CONTENT_LENGTH,
            PCWSTR::null(),
            Some(buf.as_mut_ptr().cast()),
            &mut len,
            ptr::null_mut(),
        )
    };
    if ok.is_err() || len == 0 {
        return None;
    }
    let count = (len as usize / 2).min(buf.len());
    let s = String::from_utf16_lossy(&buf[..count]);
    s.trim().parse::<u64>().ok()
}

fn query_retry_after(req: *mut c_void) -> Option<u64> {
    let mut buf = [0u16; 64];
    let mut len = (buf.len() * std::mem::size_of::<u16>()) as u32;
    let ok = unsafe {
        WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_RETRY_AFTER,
            PCWSTR::null(),
            Some(buf.as_mut_ptr().cast()),
            &mut len,
            ptr::null_mut(),
        )
    };
    if ok.is_err() || len == 0 {
        return None;
    }
    let count = (len as usize / 2).min(buf.len());
    let s = String::from_utf16_lossy(&buf[..count]);
    s.trim().parse::<u64>().ok()
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_parsing_enforces_https_except_loopback_hook() {
        let u = parse_url("https://api.subsource.net/api/v1/movies?q=a", false).unwrap();
        assert!(u.https);
        assert_eq!(u.host, "api.subsource.net");
        assert_eq!(u.port, 443);
        assert_eq!(u.path_and_query, "/api/v1/movies?q=a");

        assert!(parse_url("http://127.0.0.1:8080/x", false).is_none());
        assert!(parse_url("http://example.com/x", true).is_none());

        let local = parse_url("http://127.0.0.1:18080/api/v1/subtitles", true).unwrap();
        assert!(!local.https);
        assert_eq!(local.host, "127.0.0.1");
        assert_eq!(local.port, 18080);
        assert_eq!(local.path_and_query, "/api/v1/subtitles");
    }

    #[test]
    fn percent_encodes_query_values() {
        assert_eq!(url_encode("The Matrix 2"), "The%20Matrix%202");
        assert_eq!(url_encode("a&b=c+d"), "a%26b%3Dc%2Bd");
    }
}
