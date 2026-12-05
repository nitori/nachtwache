//! Fetching one URL: a single request without following redirects, with a
//! size limit on the body and the pacing limits that apply across all sites.

use std::net::IpAddr;
use std::time::Duration;

use anyhow::Context;
use encoding_rs::{Encoding, UTF_8};
use reqwest::header::{CONTENT_TYPE, HeaderMap, LOCATION, RETRY_AFTER};
use reqwest::redirect::Policy;
use tokio::sync::Semaphore;
use tokio::time::Instant;
use url::Url;

use super::throttle::IpCeiling;
use crate::config::Config;

/// The response to one request.
#[derive(Debug, Clone)]
pub struct Fetched {
    pub status: u16,
    pub headers: HeaderMap,
    /// The `Content-Type` header as sent, e.g. `text/html; charset=utf-8`.
    pub content_type: Option<String>,
    /// The `Location` header of a redirect, as sent.
    pub location: Option<String>,
    /// `Retry-After` in seconds, if the server named a number.
    pub retry_after_s: Option<i64>,
    /// The decoded body. Only read for HTML; `None` for everything else.
    pub body: Option<String>,
    /// The size limit in bytes, if the body was larger and the rest was cut off.
    pub cut_off_at: Option<usize>,
    pub response_ms: i64,
}

impl Fetched {
    pub fn is_html(&self) -> bool {
        self.content_type.as_deref().is_some_and(is_html)
    }
}

/// Why no response was received.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchError {
    /// The host name did not resolve.
    Dns,
    /// No connection, including TLS failures.
    Connect,
    Timeout,
    /// The connection broke while the response was read.
    Body,
    Other,
}

impl FetchError {
    /// The short name stored in `pages.fetch_error`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dns => "dns",
            Self::Connect => "connect",
            Self::Timeout => "timeout",
            Self::Body => "body",
            Self::Other => "request",
        }
    }
}

/// Sends the crawler's requests. One instance is shared by all site workers.
#[derive(Debug)]
pub struct Fetcher {
    client: reqwest::Client,
    max_body_bytes: usize,
    ip_ceiling: Option<IpCeiling>,
    permits: Semaphore,
}

impl Fetcher {
    pub fn new(config: &Config) -> anyhow::Result<Self> {
        let client = reqwest::Client::builder()
            .user_agent(&config.user_agent)
            .redirect(Policy::none())
            .timeout(Duration::from_secs(config.request_timeout_s))
            .connect_timeout(Duration::from_secs(config.request_timeout_s.min(15)))
            .build()
            .context("cannot build the HTTP client")?;
        Ok(Self {
            client,
            max_body_bytes: config.max_body_bytes,
            ip_ceiling: IpCeiling::new(config.per_ip_max_per_minute),
            permits: Semaphore::new(config.max_concurrent_requests),
        })
    }

    /// Requests that had to wait for the ceiling per IP address since the
    /// last call.
    pub fn take_held_back(&self) -> u64 {
        self.ip_ceiling
            .as_ref()
            .map_or(0, IpCeiling::take_held_back)
    }

    /// Looks the host up and waits until a request to its address fits under
    /// the ceiling per IP address.
    async fn admit(&self, url: &Url) -> Result<(), FetchError> {
        let ip = resolve(url).await?;
        if let Some(ceiling) = &self.ip_ceiling {
            ceiling.wait(ip).await;
        }
        Ok(())
    }

    /// Requests `url` once. Waits for the ceiling per IP address and for a
    /// free request slot first.
    pub async fn fetch(&self, url: &Url) -> Result<Fetched, FetchError> {
        self.admit(url).await?;
        let _permit = self
            .permits
            .acquire()
            .await
            .map_err(|_| FetchError::Other)?;

        let started = Instant::now();
        let mut response = self
            .client
            .get(url.clone())
            .send()
            .await
            .map_err(classify)?;

        let headers = response.headers().clone();
        let content_type = header_text(&headers, CONTENT_TYPE.as_str());
        let mut cut_off_at = None;
        let body = if content_type.as_deref().is_some_and(is_html) {
            let (bytes, cut_off) = read_limited(&mut response, self.max_body_bytes).await?;
            cut_off_at = cut_off.then_some(self.max_body_bytes);
            Some(decode(&bytes, content_type.as_deref()))
        } else {
            // Not parsed, so not downloaded: dropping the response ends it.
            None
        };

        Ok(Fetched {
            status: response.status().as_u16(),
            location: header_text(&headers, LOCATION.as_str()),
            retry_after_s: header_text(&headers, RETRY_AFTER.as_str())
                .and_then(|value| value.trim().parse().ok())
                .filter(|seconds| *seconds >= 0),
            content_type,
            headers,
            body,
            cut_off_at,
            response_ms: i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX),
        })
    }

    /// Requests a file the crawler reads itself (`robots.txt`, a sitemap),
    /// with the same pacing as [`Fetcher::fetch`]. The body of a 2xx answer is
    /// read whatever its type, up to `max_bytes`.
    pub async fn fetch_file(&self, url: &Url, max_bytes: usize) -> Result<FetchedFile, FetchError> {
        self.admit(url).await?;
        let _permit = self
            .permits
            .acquire()
            .await
            .map_err(|_| FetchError::Other)?;

        let mut response = self
            .client
            .get(url.clone())
            .send()
            .await
            .map_err(classify)?;
        let status = response.status().as_u16();
        let body = if response.status().is_success() {
            read_limited(&mut response, max_bytes).await?.0
        } else {
            Vec::new()
        };
        Ok(FetchedFile { status, body })
    }
}

/// The answer to a request for a file.
#[derive(Debug, Clone)]
pub struct FetchedFile {
    pub status: u16,
    /// The raw body of a 2xx answer; empty otherwise.
    pub body: Vec<u8>,
}

/// Reads the body up to the size limit and cuts off the rest. Returns the
/// bytes and whether anything was cut off. The limit counts decompressed bytes.
async fn read_limited(
    response: &mut reqwest::Response,
    max_bytes: usize,
) -> Result<(Vec<u8>, bool), FetchError> {
    let mut bytes = Vec::new();
    let mut cut_off = false;
    while let Some(chunk) = response.chunk().await.map_err(|err| {
        if err.is_timeout() {
            FetchError::Timeout
        } else {
            FetchError::Body
        }
    })? {
        let room = max_bytes.saturating_sub(bytes.len());
        if chunk.len() > room {
            bytes.extend_from_slice(&chunk[..room]);
            cut_off = true;
            break;
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok((bytes, cut_off))
}

/// Looks the host up before the request: for the address the ceiling per IP
/// is counted on, and so that a name that does not resolve is told apart from
/// a server that does not answer.
async fn resolve(url: &Url) -> Result<IpAddr, FetchError> {
    let host = url.host_str().ok_or(FetchError::Other)?;
    let port = url.port_or_known_default().ok_or(FetchError::Other)?;
    // `lookup_host` wants IPv6 literals without the brackets a URL carries.
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let mut addresses = tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| FetchError::Dns)?;
    addresses.next().map(|a| a.ip()).ok_or(FetchError::Dns)
}

fn classify(err: reqwest::Error) -> FetchError {
    if err.is_timeout() {
        FetchError::Timeout
    } else if err.is_connect() {
        FetchError::Connect
    } else {
        FetchError::Other
    }
}

fn header_text(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

/// Whether a `Content-Type` value names an HTML document.
pub fn is_html(content_type: &str) -> bool {
    let media_type = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    matches!(media_type.as_str(), "text/html" | "application/xhtml+xml")
}

/// Decodes a body with the charset of its `Content-Type`, UTF-8 by default.
/// Invalid sequences become replacement characters.
fn decode(bytes: &[u8], content_type: Option<&str>) -> String {
    let encoding = content_type
        .and_then(charset_of)
        .and_then(|label| Encoding::for_label(label.as_bytes()))
        .unwrap_or(UTF_8);
    encoding.decode(bytes).0.into_owned()
}

fn charset_of(content_type: &str) -> Option<&str> {
    content_type.split(';').skip(1).find_map(|param| {
        let (name, value) = param.split_once('=')?;
        name.trim()
            .eq_ignore_ascii_case("charset")
            .then(|| value.trim().trim_matches('"'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_html_content_types() {
        assert!(is_html("text/html"));
        assert!(is_html("Text/HTML; charset=UTF-8"));
        assert!(is_html("application/xhtml+xml"));
        assert!(!is_html("application/pdf"));
        assert!(!is_html("text/plain"));
        assert!(!is_html(""));
    }

    #[test]
    fn finds_the_charset_parameter() {
        assert_eq!(charset_of("text/html; charset=utf-8"), Some("utf-8"));
        assert_eq!(
            charset_of("text/html; boundary=x; Charset=\"ISO-8859-1\""),
            Some("ISO-8859-1")
        );
        assert_eq!(charset_of("text/html"), None);
    }

    #[test]
    fn decodes_with_the_declared_charset() {
        // "Größe" in ISO-8859-1.
        let latin1 = [b'G', b'r', 0xF6, 0xDF, b'e'];
        assert_eq!(
            decode(&latin1, Some("text/html; charset=iso-8859-1")),
            "Größe"
        );
        assert_eq!(decode("Größe".as_bytes(), Some("text/html")), "Größe");
        assert_eq!(decode("Größe".as_bytes(), None), "Größe");
        // An unknown charset falls back to UTF-8; bad bytes don't fail.
        assert_eq!(decode(b"ok", Some("text/html; charset=nonsense")), "ok");
        assert_eq!(decode(&[0xFF, b'a'], None), "\u{FFFD}a");
    }
}
