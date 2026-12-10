//! Scanning one page: fetch it, decide whether the answer is final or a
//! temporary fault, run the checkers and store what was learned.

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::Context;
use scraper::Html;
use serde_json::json;
use sqlx::SqlitePool;
use url::Url;

use super::fetch::{FetchError, Fetched, Fetcher};
use super::links::{self, MAX_PAGINATION_LINKS, Target, UrlRules};
use super::scrap;
use super::throttle::{self, DEFAULT_RATE_LIMIT_WAIT_S, MAX_RETRY_AFTER_S};
use crate::checks::source::ScannedTarget;
use crate::checks::{self, CheckSettings, PageContext};
use crate::db;
use crate::db::pages::{PageRow, ScanResult};
use crate::db::sites::SiteRow;
use crate::issues::sync::{self, Carrier, Holder};
use crate::issues::{Finding, kind};
use crate::page::SourceKind;
use crate::time::{self, UnixSeconds};

/// 404/410 scans in a row after which the pages found through a page are scrapped.
const NOT_FOUND_SCANS_BEFORE_SCRAP: i64 = 2;

/// Seconds until a page is tried again that TYPO3 was just generating.
const BEING_GENERATED_WAIT_S: i64 = 60;

/// Seconds until a page is tried again that showed WordPress' maintenance notice.
const MAINTENANCE_WAIT_S: i64 = 300;

/// What scanning needs besides the site and the page.
#[derive(Debug, Clone)]
pub struct ScanContext {
    pub db: SqlitePool,
    pub fetcher: Arc<Fetcher>,
    /// Seconds from the start of one crawl of a site to the start of the next.
    pub crawl_every_s: i64,
}

/// How a scan ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanOutcome {
    /// The result is stored. The page waits for nothing until the next crawl.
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
    /// The page is unavailable for a moment by design (being generated,
    /// maintenance). Worth another try soon, and no sign of trouble.
    Passing { wait_s: i64 },
}

fn judge(fetched: &Result<Fetched, FetchError>) -> Verdict {
    let response = match fetched {
        Ok(response) => response,
        Err(_) => return Verdict::Fault,
    };
    let (status, body) = (response.status, response.body.as_deref());

    if status == 429 {
        Verdict::RateLimited {
            wait_s: response
                .retry_after_s
                .unwrap_or(DEFAULT_RATE_LIMIT_WAIT_S)
                .min(MAX_RETRY_AFTER_S),
        }
    } else if checks::typo3::is_being_generated(status, body) {
        // TYPO3 sends `Retry-After: 3600` with it; the page is there in seconds.
        Verdict::Passing {
            wait_s: BEING_GENERATED_WAIT_S,
        }
    } else if checks::wordpress::is_maintenance(status, body) {
        Verdict::Passing {
            wait_s: MAINTENANCE_WAIT_S,
        }
    } else if matches!(status, 408 | 500..=599) {
        Verdict::Fault
    } else {
        Verdict::Final
    }
}

/// What a finished scan means for the pages found through the scanned page.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Children {
    /// The scan says nothing about them: what the page led to before stays.
    Keep,
    /// The page leads to exactly these paths now.
    /// Each with how the page leads to it.
    Replace(BTreeMap<String, SourceKind>),
}

/// Everything a final answer says.
#[derive(Debug)]
struct Analysis {
    /// What is stored about the page.
    result: ScanResult,
    children: Children,
    /// What the checkers found on the page.
    findings: Vec<Finding>,
    /// Where the page redirects to, and the canonical it names. Both matter
    /// to the page that links here.
    redirect_to: Option<Url>,
    canonical: Option<Url>,
}

/// Scans one page of a site and stores the result.
pub async fn scan_page(
    ctx: &ScanContext,
    site: &SiteRow,
    page: &PageRow,
) -> anyhow::Result<ScanOutcome> {
    let settings = site.settings();
    let rules = UrlRules::new(&site.origin, &settings)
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
        Verdict::Passing { .. } => {}
    }

    // A temporary fault is retried a few times before it counts as the result.
    let retry_at = match verdict {
        Verdict::Final => None,
        Verdict::Fault => throttle::retry_delay_s(page.attempt).map(|delay| now + delay),
        Verdict::RateLimited { wait_s } | Verdict::Passing { wait_s } => {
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

    let check_settings = CheckSettings::new(site.expect_noindex, &settings);
    let analysis = {
        let (page, url, rules, check_settings) = (
            page.clone(),
            url.clone(),
            rules.clone(),
            check_settings.clone(),
        );
        // Parsing is CPU work and the document isn't `Send`: keep it off the async threads.
        tokio::task::spawn_blocking(move || analyze(&fetched, &page, &url, &rules, &check_settings))
            .await
            .context("analyzing the page failed")?
    };

    let mut tx = ctx.db.begin().await?;
    db::sites::save_pace(&mut tx, site.id, &pace, now).await?;

    // The page may have been deleted or pinned while its request was in flight.
    let Some(source) = db::pages::source_of(&mut tx, page.id).await? else {
        tx.commit().await?;
        return Ok(ScanOutcome::Finished);
    };

    db::pages::record_result(&mut tx, page.id, &analysis.result, now).await?;

    // What the page leads to belongs to the crawl that reached the page. A
    // page the current crawl has not reached (it is scanned on request) may
    // be gone at its end, so nothing is hung on it.
    let seq = db::sites::crawl_seq(&mut tx, site.id).await?;
    if source.crawl_seq >= seq {
        match &analysis.children {
            Children::Replace(found) => {
                let crawl = scrap::Crawl {
                    site_id: site.id,
                    max_pages: site.max_pages,
                    seq,
                    now,
                };
                scrap::sync_children(&mut tx, crawl, page.id, found).await?;
            }
            Children::Keep => {
                db::pages::carry_over_children(&mut tx, page.id, seq, now).await?;
            }
        }
    }

    // Issues about the page itself.
    let ignore_rules = sync::load_rules(&mut tx, site.id).await?;
    let carrier = Carrier {
        page_id: page.id,
        path: &page.path,
    };
    sync::page_findings(
        &mut tx,
        &ignore_rules,
        site.id,
        carrier,
        &analysis.findings,
        now,
    )
    .await?;

    // Issues about the link that leads here; they belong to the page with that link.
    let mut link_findings = checks::source::findings(
        source.kind,
        &ScannedTarget {
            page_id: page.id,
            path: &page.path,
            status: analysis
                .result
                .status
                .and_then(|status| u16::try_from(status).ok()),
            redirect_to: analysis.redirect_to.as_ref(),
            canonical: analysis.canonical.as_ref(),
        },
        &rules,
    );
    link_findings.retain(|finding| check_settings.enabled(finding.kind));
    let holder = match (source.kind, source.page_id, source.path.as_deref()) {
        (SourceKind::Sitemap, ..) => Some(Holder::Site),
        (_, Some(page_id), Some(path)) => Some(Holder::Page(Carrier { page_id, path })),
        _ => None,
    };
    let mut touched = sync::link_findings(
        &mut tx,
        &ignore_rules,
        site.id,
        page.id,
        holder,
        &link_findings,
        now,
    )
    .await?;

    touched.push(page.id);
    db::issues::refresh_page_counters(&mut tx, site.id, Some(&touched)).await?;

    // What this page says about the site as a whole.
    let mut site_findings = Vec::new();
    let mut decided = Vec::new();
    if page.path == "/" {
        decided.push(kind::ORIGIN_REDIRECT);
        if let Some(target) = &analysis.redirect_to
            && rules.classify(target.clone()) == Target::External
        {
            site_findings.push(
                Finding::warning(
                    kind::ORIGIN_REDIRECT,
                    format!(
                        "The front page redirects to another origin ({target}); \
                         the site was probably added with the wrong address"
                    ),
                )
                .details(json!({ "target": target.as_str() })),
            );
        }
    }
    if page.always_scan {
        decided.push(kind::SITE_UNREACHABLE);
        if db::pages::seeds_unreachable(&mut tx, site.id).await? {
            site_findings.push(Finding::error(
                kind::SITE_UNREACHABLE,
                "None of the always-scan pages can be reached",
            ));
        }
    }
    if !decided.is_empty() {
        site_findings.retain(|finding| check_settings.enabled(finding.kind));
        sync::site_findings(&mut tx, site.id, &decided, &site_findings, now).await?;
    }

    tx.commit().await?;
    Ok(ScanOutcome::Finished)
}

/// Works out what a final answer means: what is stored about the page, which
/// pages it leads to and what the checkers find. Pure; parses the body once.
fn analyze(
    fetched: &Result<Fetched, FetchError>,
    page: &PageRow,
    url: &Url,
    rules: &UrlRules,
    settings: &CheckSettings,
) -> Analysis {
    let document = fetched
        .as_ref()
        .ok()
        .and_then(|response| response.body.as_deref())
        .map(Html::parse_document);
    let context = PageContext {
        url,
        rules,
        settings,
        fetched,
        attempts: page.attempt + 1,
        document: document.as_ref(),
    };

    let findings = checks::run(&context);
    let redirect_to = context.redirect_target();
    let canonical = checks::indexing::canonical(&context);

    let response = match fetched {
        Ok(response) => response,
        Err(err) => {
            return Analysis {
                result: ScanResult {
                    fetch_error: Some(err.as_str().to_owned()),
                    ..ScanResult::default()
                },
                children: Children::Keep,
                findings,
                redirect_to: None,
                canonical: None,
            };
        }
    };

    let mut result = ScanResult {
        status: Some(i64::from(response.status)),
        content_type: response.content_type.clone(),
        response_ms: Some(response.response_ms),
        redirect_to: redirect_to.as_ref().map(Url::to_string),
        indexable: checks::indexing::indexable(&context),
        ..ScanResult::default()
    };

    let children = match response.status {
        200..=299 => match &document {
            Some(document) => {
                let page_links = links::extract(document, url, rules);
                result.title = page_links.title;
                let mut found: BTreeMap<String, SourceKind> = page_links
                    .internal
                    .into_iter()
                    .map(|path| (path, SourceKind::Link))
                    .collect();
                // The first pages of a list are enough. A page that is one of
                // them already does not go further into the list.
                if page.source_kind != SourceKind::Pagination {
                    found.extend(
                        page_links
                            .pagination
                            .into_iter()
                            .take(MAX_PAGINATION_LINKS)
                            .map(|path| (path, SourceKind::Pagination)),
                    );
                }
                Children::Replace(found)
            }
            // Not HTML: it links to nothing.
            None => Children::Replace(BTreeMap::new()),
        },
        300..=399 => match &redirect_to {
            Some(target) => {
                let mut found = BTreeMap::new();
                if let Target::Internal(path) = rules.classify(target.clone())
                    && path != page.path
                {
                    found.insert(path, SourceKind::Redirect);
                }
                Children::Replace(found)
            }
            // A 3xx without a usable target (e.g. 304) says nothing.
            None => Children::Keep,
        },
        404 | 410 => {
            result.not_found_streak = page.not_found_streak + 1;
            if result.not_found_streak >= NOT_FOUND_SCANS_BEFORE_SCRAP {
                Children::Replace(BTreeMap::new())
            } else {
                Children::Keep
            }
        }
        _ => Children::Keep,
    };

    Analysis {
        result,
        children,
        findings,
        redirect_to,
        canonical,
    }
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
            cut_off_at: None,
            response_ms: 1,
        })
    }

    fn html(status: u16, body: &str) -> Result<Fetched, FetchError> {
        response(status, Some(3600)).map(|response| Fetched {
            content_type: Some("text/html".to_owned()),
            body: Some(body.to_owned()),
            ..response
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
        assert_eq!(
            judge(&html(503, "<h1>Service Unavailable</h1>")),
            Verdict::Fault
        );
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

    #[test]
    fn pages_that_are_away_for_a_moment_are_tried_again_soon() {
        // TYPO3's `Retry-After` of an hour is not taken at its word.
        assert_eq!(
            judge(&html(
                503,
                "<meta http-equiv=\"refresh\" content=\"10\"><strong>Page is being generated.</strong>"
            )),
            Verdict::Passing {
                wait_s: BEING_GENERATED_WAIT_S
            }
        );
        assert_eq!(
            judge(&html(
                503,
                "Briefly unavailable for scheduled maintenance. Check back in a minute."
            )),
            Verdict::Passing {
                wait_s: MAINTENANCE_WAIT_S
            }
        );
    }
}
