//! Sitemaps, robots.txt and the issues about a site as a whole, from end to end.

mod common;

use std::io::Write;

use axum::http::StatusCode;
use common::crawl::Crawl;
use common::fixture_site::Reply;
use flate2::Compression;
use flate2::write::GzEncoder;
use serde_json::{Value, json};

/// A `<urlset>` listing the given paths of the test website.
fn urlset(crawl: &Crawl, paths: &[&str]) -> String {
    let urls: String = paths
        .iter()
        .map(|path| format!("<url><loc>{}{path}</loc></url>", crawl.web.origin))
        .collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">{urls}</urlset>"#
    )
}

fn xml(body: &str) -> Reply {
    Reply::file("application/xml", body)
}

/// Lets a day pass for the pages and for the sitemaps, and scans again.
async fn next_day(crawl: &Crawl) -> Vec<String> {
    sqlx::query("UPDATE sites SET sitemap_checked_at = sitemap_checked_at - 86400 WHERE id = ?")
        .bind(crawl.site_id)
        .execute(&crawl.app.state.db)
        .await
        .unwrap();
    crawl.rerun().await
}

/// The open issues about the site as a whole, as `kind` or `kind fingerprint`.
async fn site_issues(crawl: &Crawl) -> Vec<Value> {
    crawl.items("/issues?scope=site").await
}

fn kinds(issues: &[Value]) -> Vec<&str> {
    let mut kinds: Vec<&str> = issues
        .iter()
        .map(|issue| issue["kind"].as_str().unwrap())
        .collect();
    kinds.sort_unstable();
    kinds
}

// --- discovery ------------------------------------------------------------

#[tokio::test]
async fn a_site_without_robots_and_sitemap_is_crawled_as_before() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/a/"]);
    crawl.web.page("/a/", "A", &[]);
    crawl.run().await;

    assert_eq!(crawl.paths().await, ["/", "/a/"]);
    assert!(site_issues(&crawl).await.is_empty());
    assert_eq!(crawl.web.request_count("/robots.txt"), 1);
    assert_eq!(crawl.web.request_count("/sitemap.xml"), 1);

    // Read once a day, not with every page.
    crawl.rerun().await;
    assert_eq!(crawl.web.request_count("/robots.txt"), 1);
    next_day(&crawl).await;
    assert_eq!(crawl.web.request_count("/robots.txt"), 2);
}

#[tokio::test]
async fn the_default_sitemap_adds_pages_nothing_links_to() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/a/"]);
    crawl.web.page("/a/", "A", &[]);
    crawl
        .web
        .page("/versteckt/", "Versteckt", &["/versteckt/tiefer/"]);
    crawl.web.page("/versteckt/tiefer/", "Tiefer", &[]);
    crawl.web.set(
        "/sitemap.xml",
        xml(&urlset(&crawl, &["/", "/a/", "/versteckt/", "/a/#anker"])),
    );
    crawl.run().await;

    assert_eq!(
        crawl.paths().await,
        ["/", "/a/", "/versteckt/", "/versteckt/tiefer/"]
    );
    let pages = crawl.pages().await;
    assert_eq!(
        pages["/versteckt/"]["source"],
        json!({ "kind": "sitemap", "url": format!("{}/sitemap.xml", crawl.web.origin) })
    );
    assert_eq!(pages["/versteckt/"]["status"], 200);
    assert_eq!(pages["/versteckt/"]["in_sitemap"], true);
    // Found on the start page as well; the sitemap was first.
    assert_eq!(pages["/a/"]["source"]["kind"], "sitemap");
    assert_eq!(pages["/"]["source"]["kind"], "seed");
    assert_eq!(pages["/"]["in_sitemap"], true);
    assert_eq!(pages["/versteckt/tiefer/"]["source"]["kind"], "link");
    assert_eq!(pages["/versteckt/tiefer/"]["in_sitemap"], false);

    assert_eq!(
        crawl.list_paths("in_sitemap=true").await,
        ["/", "/a/", "/versteckt/"]
    );
    assert_eq!(
        crawl.list_paths("in_sitemap=false").await,
        ["/versteckt/tiefer/"]
    );
}

#[tokio::test]
async fn robots_txt_names_the_sitemaps_and_indexes_are_followed() {
    let crawl = Crawl::new().await;
    let origin = crawl.web.origin.clone();
    crawl.web.page("/", "Start", &[]);
    for path in ["/seiten/1/", "/news/1/", "/gepackt/1/"] {
        crawl.web.page(path, path, &[]);
    }
    crawl.web.set(
        "/robots.txt",
        Reply::file(
            "text/plain",
            &format!(
                "User-agent: *\nDisallow: /typo3/\n\n\
                 Sitemap: {origin}/index.xml\n\
                 Sitemap: https://elsewhere.example/sitemap.xml\n"
            ),
        ),
    );
    crawl.web.set(
        "/index.xml",
        xml(&format!(
            "<sitemapindex xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\
             <sitemap><loc>{origin}/seiten.xml</loc></sitemap>\
             <sitemap><loc>{origin}/news.xml?page=1&amp;x=2</loc></sitemap>\
             <sitemap><loc>{origin}/gepackt.xml.gz</loc></sitemap>\
             <sitemap><loc>{origin}/index.xml</loc></sitemap>\
             </sitemapindex>"
        )),
    );
    crawl
        .web
        .set("/seiten.xml", xml(&urlset(&crawl, &["/seiten/1/"])));
    crawl
        .web
        .set("/news.xml?page=1&x=2", xml(&urlset(&crawl, &["/news/1/"])));

    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(urlset(&crawl, &["/gepackt/1/"]).as_bytes())
        .unwrap();
    crawl.web.set(
        "/gepackt.xml.gz",
        Reply::bytes("application/gzip", encoder.finish().unwrap()),
    );
    crawl.run().await;

    assert_eq!(
        crawl.paths().await,
        ["/", "/gepackt/1/", "/news/1/", "/seiten/1/"]
    );
    assert_eq!(
        crawl.page("/gepackt/1/").await["source"]["url"],
        format!("{origin}/gepackt.xml.gz")
    );
    // The usual place is not tried when robots.txt names the sitemaps.
    assert_eq!(crawl.web.request_count("/sitemap.xml"), 0);
    assert_eq!(crawl.web.request_count("/index.xml"), 1, "no loop");
    assert!(site_issues(&crawl).await.is_empty());
}

#[tokio::test]
async fn of_a_sitemap_of_records_only_a_sample_becomes_pages() {
    let crawl = Crawl::new().await;
    let origin = crawl.web.origin.clone();
    // One of the records is linked, so it is a page anyway.
    crawl.web.page("/", "Start", &["/news/1/"]);

    let seiten: Vec<String> = (1..=15).map(|n| format!("/seite/{n}/")).collect();
    let news: Vec<String> = (1..=40).map(|n| format!("/news/{n}/")).collect();
    for path in seiten.iter().chain(&news) {
        crawl.web.page(path, path, &[]);
    }
    crawl.web.set(
        "/sitemap.xml",
        xml(&format!(
            "<sitemapindex xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\
             <sitemap><loc>{origin}/sitemap.xml?sitemap=pages</loc></sitemap>\
             <sitemap><loc>{origin}/sitemap.xml?sitemap=news</loc></sitemap>\
             </sitemapindex>"
        )),
    );
    let listing = |paths: &[String]| {
        let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
        xml(&urlset(&crawl, &paths))
    };
    crawl
        .web
        .set("/sitemap.xml?sitemap=pages", listing(&seiten));
    crawl.web.set("/sitemap.xml?sitemap=news", listing(&news));
    crawl.run().await;

    let pages = crawl.pages().await;
    let count = |prefix: &str| pages.keys().filter(|path| path.starts_with(prefix)).count();
    // Every page, but of the records only ten, next to the linked one unless
    // it is one of the ten (which ten changes from week to week).
    assert_eq!(count("/seite/"), 15);
    let linked = usize::from(pages["/news/1/"]["source"]["kind"] == "link");
    assert_eq!(count("/news/"), 10 + linked);

    // The same ten on the next day: nothing is dropped, nothing is new.
    let before: Vec<String> = pages.keys().cloned().collect();
    next_day(&crawl).await;
    assert_eq!(crawl.paths().await, before);
    // A record that is a page for another reason still says it is listed.
    assert_eq!(crawl.page("/news/1/").await["in_sitemap"], true);
}

#[tokio::test]
async fn records_listed_in_full_before_shrink_to_the_sample() {
    let crawl = Crawl::new().await;
    let origin = crawl.web.origin.clone();
    crawl.web.page("/", "Start", &[]);
    let news: Vec<String> = (1..=40).map(|n| format!("/news/{n}/")).collect();
    for path in &news {
        crawl.web.page(path, path, &[]);
    }
    let paths: Vec<&str> = news.iter().map(String::as_str).collect();

    // A sitemap that stands for itself is read in full.
    crawl.web.set("/sitemap.xml", xml(&urlset(&crawl, &paths)));
    crawl.run().await;
    assert_eq!(crawl.paths().await.len(), 41);

    // The same entries as one of the sitemaps of an index.
    crawl.web.set(
        "/sitemap.xml",
        xml(&format!(
            "<sitemapindex xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\
             <sitemap><loc>{origin}/sitemap-type/news/sitemap.xml</loc></sitemap>\
             </sitemapindex>"
        )),
    );
    crawl.web.set(
        "/sitemap-type/news/sitemap.xml",
        xml(&urlset(&crawl, &paths)),
    );
    next_day(&crawl).await;
    assert_eq!(crawl.paths().await.len(), 11);
}

#[tokio::test]
async fn url_rules_and_the_page_cap_apply_to_sitemap_entries() {
    let crawl = Crawl::with_settings(json!({
        "max_pages": 3,
        "exclude_patterns": ["^/suche/"],
        "ignore_query_params": ["^utm_"]
    }))
    .await;
    crawl.web.page("/", "Start", &[]);
    for path in ["/a/", "/b/", "/c/"] {
        crawl.web.page(path, path, &[]);
    }
    crawl.web.set(
        "/sitemap.xml",
        xml(&urlset(
            &crawl,
            &["/suche/?q=x", "/a/?utm_source=x", "/b/", "/c/"],
        )),
    );
    crawl.run().await;

    assert_eq!(crawl.paths().await, ["/", "/a/", "/b/"]);
}

// --- scrapping ------------------------------------------------------------

#[tokio::test]
async fn a_page_that_leaves_the_sitemap_is_scrapped_unless_something_links_to_it() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/verlinkt/"]);
    crawl.web.page("/verlinkt/", "Verlinkt", &[]);
    crawl
        .web
        .page("/nur-sitemap/", "Nur Sitemap", &["/nur-sitemap/kind/"]);
    crawl.web.page("/nur-sitemap/kind/", "Kind", &[]);
    crawl
        .web
        .set("/sitemap.xml", xml(&urlset(&crawl, &["/nur-sitemap/"])));
    crawl.run().await;
    assert_eq!(crawl.paths().await.len(), 4);

    // The entry moves to another page.
    crawl
        .web
        .set("/sitemap.xml", xml(&urlset(&crawl, &["/verlinkt/"])));
    let scanned = next_day(&crawl).await;

    assert_eq!(crawl.paths().await, ["/", "/verlinkt/"]);
    assert_eq!(
        scanned,
        ["/", "/verlinkt/"],
        "scrapped pages are not requested"
    );
    let page = crawl.page("/verlinkt/").await;
    assert_eq!(page["in_sitemap"], true);
    assert_eq!(page["source"]["kind"], "link", "the source stays");
}

#[tokio::test]
async fn a_sitemap_that_cannot_be_fetched_takes_nothing_away() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &[]);
    crawl.web.page("/a/", "A", &[]);
    crawl
        .web
        .set("/sitemap.xml", xml(&urlset(&crawl, &["/a/"])));
    crawl.run().await;

    crawl.web.set("/sitemap.xml", Reply::status(503));
    next_day(&crawl).await;
    assert_eq!(crawl.paths().await, ["/", "/a/"]);
    assert_eq!(crawl.page("/a/").await["in_sitemap"], true);

    // Gone for good: now its pages go.
    crawl.web.remove("/sitemap.xml");
    next_day(&crawl).await;
    assert_eq!(crawl.paths().await, ["/"]);
}

#[tokio::test]
async fn a_site_rescan_reads_the_sitemaps_again_at_once() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &[]);
    crawl.web.page("/neu/", "Neu", &[]);
    crawl.run().await;

    crawl
        .web
        .set("/sitemap.xml", xml(&urlset(&crawl, &["/neu/"])));
    crawl.rerun().await;
    assert_eq!(crawl.paths().await, ["/"], "not before its day is over");

    let (status, _) = crawl.app.post_empty(&crawl.url("/rescan")).await;
    assert_eq!(status, StatusCode::OK);
    crawl.run().await;
    assert_eq!(crawl.paths().await, ["/", "/neu/"]);
}

// --- issues about the site ------------------------------------------------

#[tokio::test]
async fn a_broken_sitemap_is_reported() {
    let crawl = Crawl::new().await;
    let origin = crawl.web.origin.clone();
    crawl.web.page("/", "Start", &[]);
    crawl.web.set(
        "/robots.txt",
        Reply::file(
            "text/plain",
            &format!("Sitemap: {origin}/fehlt.xml\nSitemap: {origin}/kaputt.xml\n"),
        ),
    );
    crawl
        .web
        .set("/kaputt.xml", Reply::file("text/html", "<h1>Wartung</h1>"));
    crawl.run().await;

    let issues = site_issues(&crawl).await;
    assert_eq!(kinds(&issues), ["sitemap_invalid", "sitemap_invalid"]);
    assert!(issues.iter().all(|issue| issue["page"].is_null()));
    assert!(issues.iter().all(|issue| issue["severity"] == "warning"));
    let missing = issues
        .iter()
        .find(|issue| issue["details"]["url"] == format!("{origin}/fehlt.xml"))
        .expect("issue about the missing sitemap");
    assert_eq!(missing["details"]["problem"], "returns 404");
    assert_eq!(crawl.site().await["issues"]["warnings"], 2);

    // Site-level issues have no page to ignore them on.
    let (status, _) = crawl
        .app
        .post_empty(&crawl.url(&format!("/issues/{}/ignore", missing["id"])))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // One is repaired.
    crawl.web.set("/fehlt.xml", xml(&urlset(&crawl, &["/"])));
    next_day(&crawl).await;
    let issues = site_issues(&crawl).await;
    assert_eq!(kinds(&issues), ["sitemap_invalid"]);
    assert_eq!(issues[0]["details"]["url"], format!("{origin}/kaputt.xml"));
}

#[tokio::test]
async fn robots_txt_that_shuts_everyone_out_is_reported() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &[]);
    crawl.web.set(
        "/robots.txt",
        Reply::file("text/plain", "User-agent: *\nDisallow: /\n"),
    );
    crawl.run().await;
    assert_eq!(kinds(&site_issues(&crawl).await), ["robots_disallow_all"]);

    // The crawl itself is not held back by it.
    assert_eq!(crawl.page("/").await["status"], 200);

    crawl.web.set(
        "/robots.txt",
        Reply::file("text/plain", "User-agent: *\nDisallow: /typo3/\n"),
    );
    next_day(&crawl).await;
    assert!(site_issues(&crawl).await.is_empty());
}

#[tokio::test]
async fn a_staging_site_may_shut_everyone_out() {
    let crawl = Crawl::with_site(json!({ "expect_noindex": true })).await;
    crawl.web.html(
        "/",
        "Start",
        r#"<meta name="robots" content="noindex">"#,
        "",
    );
    crawl.web.set(
        "/robots.txt",
        Reply::file("text/plain", "User-agent: *\nDisallow: /\n"),
    );
    crawl.run().await;
    assert!(site_issues(&crawl).await.is_empty());
}

#[tokio::test]
async fn site_level_kinds_can_be_switched_off() {
    let crawl = Crawl::with_settings(json!({ "disabled_checks": ["robots_disallow_all"] })).await;
    crawl.web.page("/", "Start", &[]);
    crawl.web.set(
        "/robots.txt",
        Reply::file("text/plain", "User-agent: *\nDisallow: /\n"),
    );
    crawl.run().await;
    assert!(site_issues(&crawl).await.is_empty());
}

#[tokio::test]
async fn a_front_page_that_redirects_to_another_origin_is_reported() {
    let crawl = Crawl::new().await;
    crawl
        .web
        .set("/", Reply::redirect(301, "https://www.elsewhere.example/"));
    crawl.run().await;

    let issues = site_issues(&crawl).await;
    assert_eq!(kinds(&issues), ["origin_redirect"]);
    assert_eq!(
        issues[0]["details"]["target"],
        "https://www.elsewhere.example/"
    );

    // A redirect within the site is fine.
    crawl.web.set("/", Reply::redirect(302, "/de/"));
    crawl.web.page("/de/", "Start", &[]);
    crawl.rerun().await;
    assert!(site_issues(&crawl).await.is_empty());
}

#[tokio::test]
async fn a_site_that_cannot_be_reached_is_reported_after_the_retries() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &[]);
    crawl.run().await;

    // Nothing listens on port 9; the pages of the site move there.
    sqlx::query("UPDATE sites SET origin = 'http://127.0.0.1:9' WHERE id = ?")
        .bind(crawl.site_id)
        .execute(&crawl.app.state.db)
        .await
        .unwrap();

    for _ in 0..3 {
        crawl.rerun().await;
        assert!(site_issues(&crawl).await.is_empty(), "still retrying");
    }
    crawl.rerun().await;
    let issues = site_issues(&crawl).await;
    assert_eq!(kinds(&issues), ["site_unreachable"]);
    assert_eq!(issues[0]["severity"], "error");
    assert_eq!(crawl.site().await["issues"]["errors"], 2, "site and page");

    // Back again.
    sqlx::query("UPDATE sites SET origin = ? WHERE id = ?")
        .bind(&crawl.web.origin)
        .bind(crawl.site_id)
        .execute(&crawl.app.state.db)
        .await
        .unwrap();
    crawl.rerun().await;
    assert!(crawl.items("/issues").await.is_empty());
}

#[tokio::test]
async fn what_is_wrong_with_a_sitemap_entry_is_an_issue_about_the_site() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &[]);
    crawl.web.set("/alt", Reply::redirect(301, "/neu/"));
    crawl.web.page("/neu/", "Neu", &[]);
    crawl.web.set(
        "/sitemap.xml",
        xml(&urlset(&crawl, &["/weg/", "/alt", "/neu/"])),
    );
    crawl.run().await;

    let issues = site_issues(&crawl).await;
    assert_eq!(kinds(&issues), ["broken_link", "link_to_redirect"]);
    let broken = issues
        .iter()
        .find(|issue| issue["kind"] == "broken_link")
        .unwrap();
    assert_eq!(
        broken["message"],
        "The sitemap lists /weg/, which returns 404"
    );
    assert!(broken["page"].is_null());
    // The missing page carries its own issue as usual.
    assert_eq!(crawl.tags("/weg/").await, ["not_found"]);

    // The sitemap is cleaned up.
    crawl
        .web
        .set("/sitemap.xml", xml(&urlset(&crawl, &["/neu/"])));
    next_day(&crawl).await;
    assert!(crawl.items("/issues?state=open").await.is_empty());
    assert_eq!(crawl.paths().await, ["/", "/neu/"]);
}
