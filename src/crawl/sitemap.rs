//! Sitemaps: a shortcut to the pages of a site. Once a day `robots.txt` is
//! read for `Sitemap:` lines (`/sitemap.xml` is tried without one), the
//! sitemaps and sitemap indexes are followed, and the listed URLs of the site
//! become pages. The crawl works without a sitemap; it only finds pages sooner.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::Read;
use std::sync::LazyLock;

use flate2::read::GzDecoder;
use regex::Regex;
use serde_json::json;
use url::Url;

use super::fetch::FetchedFile;
use super::links::{Target, UrlRules};
use super::robots;
use super::scan::ScanContext;
use super::scrap;
use crate::checks::CheckSettings;
use crate::db;
use crate::db::sites::SiteRow;
use crate::issues::{Finding, kind, sync};
use crate::time::{self, UnixSeconds};

/// Most sitemap files that are read for one site in one go.
const MAX_FILES: usize = 50;

/// Largest sitemap file that is downloaded, and its largest size unpacked.
/// The sitemap protocol allows 50 MB per file.
const MAX_DOWNLOAD_BYTES: usize = 50_000_000;
const MAX_UNPACKED_BYTES: u64 = 50_000_000;

const MAX_ROBOTS_BYTES: usize = 500_000;

/// The content of one sitemap file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sitemap {
    /// The page URLs of a `<urlset>`.
    Urls(Vec<String>),
    /// The sitemap URLs of a `<sitemapindex>`.
    Index(Vec<String>),
}

static ROOT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"<(?:[A-Za-z][\w.\-]*:)?(urlset|sitemapindex)[\s>]").expect("valid pattern")
});

/// `<loc>` without a prefix: `<image:loc>` and the like are not pages.
static LOC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<loc>(.*?)</loc>").expect("valid pattern"));

/// Reads a sitemap file, gzipped or not. The format is rigid enough to be
/// read without an XML parser, which also forgives small mistakes in it.
pub fn parse(bytes: &[u8]) -> Result<Sitemap, &'static str> {
    let unpacked;
    let bytes = if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut buffer = Vec::new();
        GzDecoder::new(bytes)
            .take(MAX_UNPACKED_BYTES)
            .read_to_end(&mut buffer)
            .map_err(|_| "is not a valid gzip file")?;
        unpacked = buffer;
        unpacked.as_slice()
    } else {
        bytes
    };
    let text = String::from_utf8_lossy(bytes);

    let root = ROOT
        .captures(&text)
        .ok_or("is neither a <urlset> nor a <sitemapindex>")?;
    let locations = LOC
        .captures_iter(&text)
        .map(|loc| unescape(&loc[1]))
        .filter(|loc| !loc.is_empty())
        .collect();

    Ok(match &root[1] {
        "sitemapindex" => Sitemap::Index(locations),
        _ => Sitemap::Urls(locations),
    })
}

/// The text of an XML element: CDATA unwrapped, the predefined entities resolved.
fn unescape(raw: &str) -> String {
    let raw = raw.trim();
    if let Some(cdata) = raw
        .strip_prefix("<![CDATA[")
        .and_then(|rest| rest.strip_suffix("]]>"))
    {
        return cdata.trim().to_owned();
    }
    raw.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// What an answer to a request for a file means.
enum Answer {
    Content(Vec<u8>),
    /// A definite "not here" (404 and the like).
    Missing(u16),
    /// No usable answer right now; says nothing about the file.
    Fault,
}

async fn get(ctx: &ScanContext, url: &Url, max_bytes: usize) -> Answer {
    match ctx.fetcher.fetch_file(url, max_bytes).await {
        Ok(FetchedFile {
            status: 200..=299,
            body,
        }) => Answer::Content(body),
        Ok(FetchedFile {
            status: 408 | 429 | 500..=599,
            ..
        })
        | Err(_) => Answer::Fault,
        Ok(FetchedFile { status, .. }) => Answer::Missing(status),
    }
}

/// Whether the sitemaps of a site should be read again.
pub fn is_due(site: &SiteRow, now: UnixSeconds, every_s: i64) -> bool {
    site.sitemap_checked_at
        .is_none_or(|checked_at| checked_at + every_s <= now)
}

/// Reads `robots.txt` and the sitemaps of a site and brings its pages in line:
/// listed URLs become pages, `in_sitemap` is set, and pages that were only
/// known from the sitemap and are no longer listed are scrapped.
///
/// When a file could not be fetched (server error, timeout), nothing is
/// removed and nothing is resolved; the next reading decides.
pub async fn refresh(ctx: &ScanContext, site: &SiteRow) -> anyhow::Result<()> {
    let settings = site.settings();
    let checks = CheckSettings::new(site.expect_noindex, &settings);
    let Some(rules) = UrlRules::new(&site.origin, &settings) else {
        anyhow::bail!("site {} has an invalid origin", site.id);
    };
    let Some(robots_url) = rules.page_url("/robots.txt") else {
        anyhow::bail!("site {} has an invalid origin", site.id);
    };

    let mut findings = Vec::new();
    // The kinds this reading can decide about; their other open issues resolve.
    let mut decided = Vec::new();
    let mut complete = true;

    // robots.txt
    let mut queue: VecDeque<Url> = VecDeque::new();
    match get(ctx, &robots_url, MAX_ROBOTS_BYTES).await {
        Answer::Content(body) => {
            let robots = robots::parse(&String::from_utf8_lossy(&body));
            decided.push(kind::ROBOTS_DISALLOW_ALL);
            if robots.disallow_all && !site.expect_noindex {
                findings.push(Finding::warning(
                    kind::ROBOTS_DISALLOW_ALL,
                    "robots.txt shuts out all crawlers (Disallow: /)",
                ));
            }
            queue.extend(
                robots
                    .sitemaps
                    .iter()
                    .filter_map(|sitemap| robots_url.join(sitemap).ok())
                    .filter(|sitemap| on_site(sitemap, &rules)),
            );
        }
        Answer::Missing(_) => decided.push(kind::ROBOTS_DISALLOW_ALL),
        Answer::Fault => complete = false,
    }

    // Without a hint the usual place is tried; nothing there is fine.
    let hinted = !queue.is_empty();
    if !hinted && let Some(default) = rules.page_url("/sitemap.xml") {
        queue.push_back(default);
    }

    // Path -> the sitemap that lists it.
    let mut listed: BTreeMap<String, String> = BTreeMap::new();
    let mut seen: BTreeSet<Url> = queue.iter().cloned().collect();
    let mut files = 0;
    while let Some(url) = queue.pop_front() {
        if files >= MAX_FILES {
            complete = false;
            break;
        }
        files += 1;

        let body = match get(ctx, &url, MAX_DOWNLOAD_BYTES).await {
            Answer::Content(body) => body,
            Answer::Missing(status) => {
                if hinted {
                    findings.push(invalid(&url, format!("returns {status}")));
                }
                continue;
            }
            Answer::Fault => {
                complete = false;
                continue;
            }
        };
        let parsed = tokio::task::spawn_blocking(move || parse(&body)).await?;
        match parsed {
            Ok(Sitemap::Urls(locations)) => {
                for location in locations {
                    if let Ok(location) = Url::parse(&location)
                        && let Target::Internal(path) = rules.classify(location)
                    {
                        listed.entry(path).or_insert_with(|| url.to_string());
                    }
                }
            }
            Ok(Sitemap::Index(locations)) => {
                for location in locations {
                    if let Ok(location) = url.join(&location)
                        && on_site(&location, &rules)
                        && seen.insert(location.clone())
                    {
                        queue.push_back(location);
                    }
                }
            }
            Err(problem) => findings.push(invalid(&url, problem.to_owned())),
        }
    }
    if complete {
        decided.push(kind::SITEMAP_INVALID);
    }

    findings.retain(|finding| checks.enabled(finding.kind));
    let now = time::now();
    let mut tx = ctx.db.begin().await?;
    let sync =
        scrap::sync_sitemap(&mut tx, site.id, site.max_pages, &listed, complete, now).await?;
    sync::site_findings(&mut tx, site.id, &decided, &findings, now).await?;
    db::sites::set_sitemap_checked(&mut tx, site.id, now).await?;
    tx.commit().await?;

    tracing::debug!(
        site_id = site.id,
        files,
        listed = listed.len(),
        added = sync.added,
        removed = sync.removed,
        complete,
        "sitemaps read"
    );
    Ok(())
}

/// Whether a URL belongs to the site. Sitemaps elsewhere are not followed.
fn on_site(url: &Url, rules: &UrlRules) -> bool {
    !matches!(
        rules.classify(url.clone()),
        Target::External | Target::Unsupported
    )
}

fn invalid(url: &Url, problem: String) -> Finding {
    Finding::warning(
        kind::SITEMAP_INVALID,
        format!("The sitemap {url} {problem}"),
    )
    .fingerprint(url.as_str())
    .details(json!({ "url": url.as_str(), "problem": problem }))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::Compression;
    use flate2::write::GzEncoder;

    use super::*;

    const URLSET: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9"
        xmlns:image="http://www.google.com/schemas/sitemap-image/1.1">
  <url>
    <loc>https://www.example.org/</loc>
    <lastmod>2026-12-01</lastmod>
    <image:image><image:loc>https://www.example.org/bild.jpg</image:loc></image:image>
  </url>
  <url><loc>
    https://www.example.org/suche/?q=a&amp;seite=2
  </loc></url>
  <url><loc><![CDATA[https://www.example.org/produkte/?a=1&b=2]]></loc></url>
  <url><loc></loc></url>
</urlset>"#;

    #[test]
    fn a_urlset_lists_pages() {
        assert_eq!(
            parse(URLSET.as_bytes()),
            Ok(Sitemap::Urls(vec![
                "https://www.example.org/".to_owned(),
                "https://www.example.org/suche/?q=a&seite=2".to_owned(),
                "https://www.example.org/produkte/?a=1&b=2".to_owned(),
            ]))
        );
    }

    #[test]
    fn an_index_lists_sitemaps() {
        let index = r#"<?xml version="1.0"?>
            <sitemapindex xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">
              <sitemap><loc>https://www.example.org/sitemap-pages.xml</loc></sitemap>
              <sitemap><loc>https://www.example.org/sitemap-news.xml.gz</loc></sitemap>
            </sitemapindex>"#;
        assert_eq!(
            parse(index.as_bytes()),
            Ok(Sitemap::Index(vec![
                "https://www.example.org/sitemap-pages.xml".to_owned(),
                "https://www.example.org/sitemap-news.xml.gz".to_owned(),
            ]))
        );
    }

    #[test]
    fn gzipped_sitemaps_are_unpacked() {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(URLSET.as_bytes()).unwrap();
        let packed = encoder.finish().unwrap();

        assert_eq!(parse(&packed), parse(URLSET.as_bytes()));
        assert!(parse(&packed[..20]).is_err(), "a cut-off file");
    }

    #[test]
    fn an_empty_urlset_is_valid() {
        assert_eq!(
            parse(b"<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\"></urlset>"),
            Ok(Sitemap::Urls(Vec::new()))
        );
    }

    #[test]
    fn other_content_is_not_a_sitemap() {
        for content in [
            "",
            "<html><body><h1>Seite nicht gefunden</h1></body></html>",
            "<rss><channel><link>https://www.example.org/</link></channel></rss>",
        ] {
            assert!(parse(content.as_bytes()).is_err(), "{content:?}");
        }
    }
}
