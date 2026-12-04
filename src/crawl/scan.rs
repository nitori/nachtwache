//! Scanning one page: fetch it, decide whether the answer is final or a
//! temporary fault, and store what was learned.

use std::collections::BTreeSet;
use std::sync::Arc;

use anyhow::Context;
use scraper::Html;
use sqlx::SqlitePool;
use url::Url;

use super::fetch::{FetchError, Fetched, Fetcher};
use super::links::{self, Target, UrlRules};
use super::scrap;
use super::throttle::{self, DEFAULT_RATE_LIMIT_WAIT_S, MAX_RETRY_AFTER_S};
use crate::db;
use crate::db::pages::{PageRow, ScanResult};
use crate::db::sites::SiteRow;
use crate::page::SourceKind;
use crate::time::{self, UnixSeconds};

/// 404/410 scans in a row after which the pages found through a page are scrapped.
const NOT_FOUND_SCANS_BEFORE_SCRAP: i64 = 2;

/// What scanning needs besides the site and the page.
#[derive(Debug, Clone)]
pub struct ScanContext {
    pub db: SqlitePool,
    pub fetcher: Arc<Fetcher>,
    /// Seconds until a scanned page is due again.
    pub rescan_after_s: i64,
}

/// How a scan ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanOutcome {
    /// The result is stored and the page is scheduled for its next regular scan.
    Finished,
    /// A temporary fault; the page is tried again at this time.
    Retry { at: UnixSeconds },
}

/// What a response says about the state of the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    /// A definite answer, good or bad.
    Final,
    /// Server error, timeout or no connection: likely temporary.
    Fault,
    /// 429: the server asks for a pause of this many seconds.
    RateLimited { wait_s: i64 },
}

fn judge(fetched: &Result<Fetched, FetchError>) -> Verdict {
    match fetched {
        Err(_) => Verdict::Fault,
        Ok(response) => match response.status {
            429 => Verdict::RateLimited {
                wait_s: response
                    .retry_after_s
                    .unwrap_or(DEFAULT_RATE_LIMIT_WAIT_S)
                    .min(MAX_RETRY_AFTER_S),
            },
            408 | 500..=599 => Verdict::Fault,
            _ => Verdict::Final,
        },
    }
}

/// What a finished scan means for the pages found through the scanned page.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Children {
    /// The scan says nothing about them.
    Keep,
    /// The page leads to exactly these paths now.
    Replace(BTreeSet<String>, SourceKind),
}

/// Scans one page of a site and stores the result.
pub async fn scan_page(
    ctx: &ScanContext,
    site: &SiteRow,
    page: &PageRow,
) -> anyhow::Result<ScanOutcome> {
    let rules = UrlRules::new(&site.origin, &site.settings())
        .with_context(|| format!("site {} has an invalid origin", site.id))?;
    let url = rules
        .page_url(&page.path)
        .with_context(|| format!("page {} has an invalid path", page.id))?;

    let fetched = ctx.fetcher.fetch(&url).await;
    let now = time::now();
    let verdict = judge(&fetched);

    let mut pace = site.pace();
    if pace.backoff_until.is_some_and(|until| until <= now) {
        pace.backoff_until = None;
    }
    match verdict {
        Verdict::Final => pace.on_clean(),
        Verdict::Fault => pace.on_fault(),
        Verdict::RateLimited { wait_s } => pace.on_rate_limited(now + wait_s),
    }

    // A temporary fault is retried a few times before it counts as the result.
    let retry_at = match verdict {
        Verdict::Final => None,
        Verdict::Fault => throttle::retry_delay_s(page.attempt).map(|delay| now + delay),
        Verdict::RateLimited { wait_s } => {
            throttle::retry_delay_s(page.attempt).map(|_| now + wait_s)
        }
    };

    if let Some(at) = retry_at {
        let (status, error, response_ms) = match &fetched {
            Ok(response) => (
                Some(i64::from(response.status)),
                None,
                Some(response.response_ms),
            ),
            Err(err) => (None, Some(err.as_str()), None),
        };
        let mut tx = ctx.db.begin().await?;
        db::sites::save_pace(&mut tx, site.id, &pace, now).await?;
        db::pages::record_retry(&mut tx, page.id, status, error, response_ms, at).await?;
        tx.commit().await?;
        return Ok(ScanOutcome::Retry { at });
    }

    let (result, children) = interpret(fetched, page, &url, &rules).await?;

    let mut tx = ctx.db.begin().await?;
    db::sites::save_pace(&mut tx, site.id, &pace, now).await?;
    db::pages::record_result(&mut tx, page.id, &result, now, now + ctx.rescan_after_s).await?;
    if let Children::Replace(found, kind) = &children {
        scrap::sync_children(&mut tx, site.id, site.max_pages, page.id, found, *kind, now).await?;
    }
    tx.commit().await?;

    Ok(ScanOutcome::Finished)
}

/// Turns a final answer into what is stored about the page and what it means
/// for the pages found through it.
async fn interpret(
    fetched: Result<Fetched, FetchError>,
    page: &PageRow,
    url: &Url,
    rules: &UrlRules,
) -> anyhow::Result<(ScanResult, Children)> {
    let response = match fetched {
        Ok(response) => response,
        Err(err) => {
            let result = ScanResult {
                fetch_error: Some(err.as_str().to_owned()),
                ..ScanResult::default()
            };
            return Ok((result, Children::Keep));
        }
    };

    let mut result = ScanResult {
        status: Some(i64::from(response.status)),
        content_type: response.content_type.clone(),
        response_ms: Some(response.response_ms),
        ..ScanResult::default()
    };

    let children = match response.status {
        200..=299 => match response.body {
            Some(body) => {
                let (url, rules) = (url.clone(), rules.clone());
                // Parsing is CPU work and the document isn't `Send`: keep it off the async threads.
                let page_links = tokio::task::spawn_blocking(move || {
                    links::extract(&Html::parse_document(&body), &url, &rules)
                })
                .await
                .context("parsing the page failed")?;
                result.title = page_links.title;
                Children::Replace(page_links.internal, SourceKind::Link)
            }
            // Not HTML: it links to nothing.
            None => Children::Replace(BTreeSet::new(), SourceKind::Link),
        },
        300..=399 => match response.location.as_deref().and_then(|l| url.join(l).ok()) {
            Some(target) => {
                result.redirect_to = Some(target.to_string());
                let mut found = BTreeSet::new();
                if let Target::Internal(path) = rules.classify(target)
                    && path != page.path
                {
                    found.insert(path);
                }
                Children::Replace(found, SourceKind::Redirect)
            }
            // A 3xx without a usable target (e.g. 304) says nothing.
            None => Children::Keep,
        },
        404 | 410 => {
            result.not_found_streak = page.not_found_streak + 1;
            if result.not_found_streak >= NOT_FOUND_SCANS_BEFORE_SCRAP {
                Children::Replace(BTreeSet::new(), SourceKind::Link)
            } else {
                Children::Keep
            }
        }
        _ => Children::Keep,
    };

    Ok((result, children))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderMap;

    fn response(status: u16, retry_after_s: Option<i64>) -> Result<Fetched, FetchError> {
        Ok(Fetched {
            status,
            headers: HeaderMap::new(),
            content_type: None,
            location: None,
            retry_after_s,
            body: None,
            response_ms: 1,
        })
    }

    #[test]
    fn definite_answers_are_final() {
        for status in [200, 204, 301, 302, 401, 403, 404, 410, 418] {
            assert_eq!(judge(&response(status, None)), Verdict::Final, "{status}");
        }
    }

    #[test]
    fn server_trouble_is_a_fault() {
        for status in [408, 500, 502, 503, 504, 599] {
            assert_eq!(judge(&response(status, None)), Verdict::Fault, "{status}");
        }
        assert_eq!(judge(&Err(FetchError::Timeout)), Verdict::Fault);
        assert_eq!(judge(&Err(FetchError::Dns)), Verdict::Fault);
    }

    #[test]
    fn rate_limiting_honours_retry_after_within_bounds() {
        assert_eq!(
            judge(&response(429, Some(120))),
            Verdict::RateLimited { wait_s: 120 }
        );
        assert_eq!(
            judge(&response(429, None)),
            Verdict::RateLimited {
                wait_s: DEFAULT_RATE_LIMIT_WAIT_S
            }
        );
        assert_eq!(
            judge(&response(429, Some(86_400))),
            Verdict::RateLimited {
                wait_s: MAX_RETRY_AFTER_S
            }
        );
    }
}
