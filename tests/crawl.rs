//! The crawler against a local test website: discovery, sources, scrapping,
//! redirects, faults and retries, and the page endpoints that show the result.

mod common;

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use common::TestApp;
use common::crawl::Crawl;
use common::fixture_site::Reply;
use nachtwache::crawl::Crawler;
use nachtwache::crawl::fetch::Fetcher;
use nachtwache::crawl::scan::{ScanContext, ScanOutcome};
use nachtwache::crawl::worker;
use serde_json::{Value, json};

// --- discovery ------------------------------------------------------------

#[tokio::test]
async fn follows_links_through_the_whole_site() {
    let crawl = Crawl::new().await;
    crawl.web.page(
        "/",
        "Start",
        &[
            "/a/",
            "/b/",
            "https://elsewhere.example/",
            "mailto:x@example.org",
            "#top",
        ],
    );
    crawl.web.page("/a/", "A", &["/c/", "/"]);
    crawl.web.page("/b/", "B", &["/a/", "/c/#section"]);
    crawl.web.page("/c/", "C", &[]);

    let scanned = crawl.run().await;
    assert_eq!(scanned, ["/", "/a/", "/b/", "/c/"]);

    let pages = crawl.pages().await;
    assert_eq!(pages.len(), 4, "only pages of the site itself are kept");

    let start = &pages["/"];
    assert_eq!(start["status"], 200);
    assert_eq!(start["title"], "Start");
    assert_eq!(start["state"], "done");
    assert_eq!(start["tags"], json!(["ok"]));
    assert_eq!(start["source"], json!({ "kind": "seed" }));
    assert_eq!(start["url"], format!("{}/", crawl.web.origin));
    assert!(start["last_scanned_at"].is_string());

    // Each page keeps the source it was found on first.
    let home_id = start["id"].as_i64().unwrap();
    let a_id = pages["/a/"]["id"].as_i64().unwrap();
    assert_eq!(
        pages["/a/"]["source"],
        json!({ "kind": "link", "page_id": home_id, "path": "/" })
    );
    assert_eq!(
        pages["/c/"]["source"],
        json!({ "kind": "link", "page_id": a_id, "path": "/a/" })
    );

    // Every page was requested exactly once.
    for path in ["/", "/a/", "/b/", "/c/"] {
        assert_eq!(crawl.web.request_count(path), 1, "{path}");
    }

    let site = crawl.site().await;
    assert_eq!(site["state"], "idle");
    assert_eq!(site["crawl"]["pages_total"], 4);
    assert_eq!(site["crawl"]["pages_queued"], 0);
    // The crawl has ended: it says how long it took and what it left.
    assert!(site["crawl"]["finished_at"].is_string());
    assert!(site["crawl"]["next_crawl_at"].is_string());
    assert!(site["crawl"]["last_duration_s"].as_i64().unwrap() >= 0);
    assert_eq!(site["crawl"]["last_pages"], 4);
}

#[tokio::test]
async fn nothing_is_scanned_again_before_it_is_due() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/a/"]);
    crawl.web.page("/a/", "A", &[]);

    assert_eq!(crawl.run().await.len(), 2);
    assert!(crawl.run().await.is_empty());

    crawl.next_day().await;
    assert_eq!(crawl.run().await, ["/", "/a/"]);
    assert_eq!(crawl.web.request_count("/a/"), 2);
}

#[tokio::test]
async fn url_rules_of_the_site_apply() {
    let crawl = Crawl::with_settings(json!({
        "exclude_patterns": ["^/suche/"],
        "ignore_query_params": ["^utm_"]
    }))
    .await;
    crawl.web.page(
        "/",
        "Start",
        &[
            "/suche/?q=x",
            "/a/?utm_source=mail",
            "/a/",
            "/liste/?page=2",
        ],
    );
    crawl.web.page("/a/", "A", &[]);
    crawl.web.page("/liste/?page=2", "Liste 2", &[]);

    crawl.run().await;
    assert_eq!(crawl.paths().await, ["/", "/a/", "/liste/?page=2"]);
    assert_eq!(crawl.web.request_count("/suche/?q=x"), 0);
}

/// A list of six pages. Each shows one entry and a pagination to all pages.
fn paginated_list(crawl: &Crawl) {
    let path = |n: u32| match n {
        1 => "/liste/".to_owned(),
        n => format!("/liste/seite/{n}"),
    };
    for n in 1..=6 {
        let pager: String = (1..=6)
            .map(|to| format!(r#"<li><a href="{}">{to}</a></li>"#, path(to)))
            .collect();
        crawl.web.html(
            &path(n),
            &format!("Liste {n}"),
            "",
            &format!(r#"<a href="/eintrag/{n}/">Eintrag</a><ul class="pagination">{pager}</ul>"#),
        );
        crawl.web.page(&format!("/eintrag/{n}/"), "Eintrag", &[]);
    }
}

#[tokio::test]
async fn only_the_first_pages_of_a_list_are_followed() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/liste/"]);
    paginated_list(&crawl);

    crawl.run().await;
    // Three pages of the list with their entries, and nothing beyond.
    assert_eq!(
        crawl.paths().await,
        [
            "/",
            "/eintrag/1/",
            "/eintrag/2/",
            "/eintrag/3/",
            "/liste/",
            "/liste/seite/2",
            "/liste/seite/3",
        ]
    );
    assert_eq!(crawl.web.request_count("/liste/seite/4"), 0);

    // The second and third page know that they are pages of a list, which
    // is why they did not go further into it.
    let pages = crawl.pages().await;
    assert_eq!(pages["/liste/"]["source"]["kind"], "link");
    for path in ["/liste/seite/2", "/liste/seite/3"] {
        assert_eq!(pages[path]["source"]["kind"], "pagination", "{path}");
        assert_eq!(pages[path]["source"]["path"], "/liste/", "{path}");
    }

    // It stays like that on the next day.
    crawl.next_day().await;
    crawl.run().await;
    assert_eq!(crawl.paths().await.len(), 7);
}

#[tokio::test]
async fn a_list_crawled_in_full_shrinks_to_its_first_pages() {
    // Crawled without knowing what a pagination is: all six pages.
    let crawl = Crawl::with_settings(json!({ "pagination_selectors": [] })).await;
    crawl.web.page("/", "Start", &["/liste/"]);
    paginated_list(&crawl);
    crawl.run().await;
    assert_eq!(crawl.paths().await.len(), 13);

    let (status, site) = crawl
        .app
        .patch(
            &crawl.url(""),
            json!({ "settings": { "pagination_selectors": [".pagination"] } }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{site}");

    crawl.next_day().await;
    crawl.run().await;
    assert_eq!(
        crawl.paths().await,
        [
            "/",
            "/eintrag/1/",
            "/eintrag/2/",
            "/eintrag/3/",
            "/liste/",
            "/liste/seite/2",
            "/liste/seite/3",
        ]
    );
    assert_eq!(
        crawl.page("/liste/seite/2").await["source"]["kind"],
        "pagination"
    );
}

#[tokio::test]
async fn max_pages_caps_the_site() {
    let crawl = Crawl::with_settings(json!({ "max_pages": 3 })).await;
    crawl.web.page("/", "Start", &["/1/", "/2/", "/3/", "/4/"]);
    for path in ["/1/", "/2/", "/3/", "/4/"] {
        crawl.web.page(path, path, &[]);
    }

    crawl.run().await;
    assert_eq!(crawl.paths().await, ["/", "/1/", "/2/"]);
}

#[tokio::test]
async fn files_are_recorded_but_not_parsed() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/preisliste.pdf"]);
    crawl.web.set(
        "/preisliste.pdf",
        Reply::file(
            "application/pdf",
            r#"<a href="/versteckt/">nicht folgen</a>"#,
        ),
    );

    crawl.run().await;
    let pages = crawl.pages().await;
    assert_eq!(pages.len(), 2);
    let pdf = &pages["/preisliste.pdf"];
    assert_eq!(pdf["status"], 200);
    assert_eq!(pdf["content_type"], "application/pdf");
    assert!(pdf["title"].is_null());
}

#[tokio::test]
async fn files_are_counted_but_not_listed_as_pages() {
    let crawl = Crawl::new().await;
    crawl
        .web
        .page("/", "Start", &["/preisliste.pdf", "/alt.pdf", "/kontakt/"]);
    crawl.web.page("/kontakt/", "Kontakt", &[]);
    crawl
        .web
        .set("/preisliste.pdf", Reply::file("application/pdf", "%PDF"));
    // A file ending says nothing: this one is a page.
    crawl.web.page("/alt.pdf", "Doch eine Seite", &[]);
    crawl.run().await;

    assert_eq!(crawl.list_paths("").await, ["/", "/alt.pdf", "/kontakt/"]);
    assert_eq!(
        crawl.list_paths("files=true").await,
        ["/", "/alt.pdf", "/kontakt/", "/preisliste.pdf"]
    );
    assert_eq!(crawl.list_paths("files=only").await, ["/preisliste.pdf"]);
    assert_eq!(crawl.list_paths("tag=not_html").await, ["/preisliste.pdf"]);
    assert_eq!(crawl.list_paths("tag=ok").await.len(), 3);

    let site = crawl.site().await;
    assert_eq!(site["crawl"]["pages_total"], 3);
    assert_eq!(site["crawl"]["files"], 1);
    let tags = crawl.items("/tags").await;
    assert_eq!(tags[0]["tag"], "ok");
    assert_eq!(tags[0]["pages"], 3);

    let (status, _) = crawl.app.get(&crawl.url("/pages?files=maybe")).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // A file that is gone is a broken link on the page that links to it, and
    // shows up as a page with a problem.
    crawl.web.remove("/preisliste.pdf");
    crawl.rerun().await;
    assert_eq!(
        crawl.list_paths("has_issues=true").await,
        ["/", "/preisliste.pdf"]
    );
    assert_eq!(crawl.tags("/").await, ["broken_link"]);
    let site = crawl.site().await;
    assert_eq!(site["crawl"]["pages_total"], 4);
    assert_eq!(site["crawl"]["files"], 0);
}

// --- sources and scrapping ------------------------------------------------

#[tokio::test]
async fn a_page_whose_link_is_gone_is_scrapped_with_everything_found_through_it() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/a/", "/b/"]);
    crawl.web.page("/a/", "A", &["/a/1/"]);
    crawl.web.page("/a/1/", "A1", &["/a/1/x/"]);
    crawl.web.page("/a/1/x/", "A1X", &[]);
    crawl.web.page("/b/", "B", &[]);
    crawl.run().await;
    assert_eq!(crawl.paths().await.len(), 5);

    // The start page no longer links to /a/.
    crawl.web.page("/", "Start", &["/b/"]);
    crawl.next_day().await;
    let scanned = crawl.run().await;

    assert_eq!(crawl.paths().await, ["/", "/b/"]);
    assert_eq!(
        scanned,
        ["/", "/b/"],
        "scrapped pages are not requested again"
    );
}

#[tokio::test]
async fn a_scrapped_page_comes_back_through_another_page() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/a/", "/b/"]);
    crawl.web.page("/a/", "A", &["/c/"]);
    crawl.web.page("/b/", "B", &["/c/"]);
    crawl.web.page("/c/", "C", &[]);
    crawl.run().await;
    assert_eq!(crawl.pages().await["/c/"]["source"]["path"], "/a/");

    // /a/ drops its link. /c/ is scrapped when /a/ is scanned and found again
    // when /b/ is scanned afterwards.
    crawl.web.page("/a/", "A", &[]);
    crawl.next_day().await;
    crawl.run().await;

    let pages = crawl.pages().await;
    assert_eq!(pages.len(), 4);
    assert_eq!(pages["/c/"]["source"]["path"], "/b/");
    assert_eq!(pages["/c/"]["status"], 200, "it was scanned again");
}

#[tokio::test]
async fn a_failed_scan_of_the_source_scraps_nothing() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/a/"]);
    crawl.web.page("/a/", "A", &[]);
    crawl.run().await;

    crawl.web.set("/", Reply::status(503));
    crawl.next_day().await;
    crawl.run().await;

    assert_eq!(crawl.paths().await, ["/", "/a/"]);
}

#[tokio::test]
async fn pages_behind_a_404_are_scrapped_after_the_second_404() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/a/"]);
    crawl.web.page("/a/", "A", &["/a/1/"]);
    crawl.web.page("/a/1/", "A1", &[]);
    crawl.run().await;

    crawl.web.remove("/a/");
    crawl.next_day().await;
    crawl.run().await;
    let pages = crawl.pages().await;
    assert_eq!(pages["/a/"]["status"], 404);
    assert!(pages.contains_key("/a/1/"), "one 404 could be a blip");

    crawl.next_day().await;
    crawl.run().await;
    assert_eq!(
        crawl.paths().await,
        ["/", "/a/"],
        "the 404 page stays while it is linked; what was behind it goes"
    );
}

#[tokio::test]
async fn always_scan_pages_are_never_scrapped() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/a/"]);
    crawl.web.page("/a/", "A", &["/a/1/"]);
    crawl.web.page("/a/1/", "A1", &[]);
    crawl.run().await;

    // Pinning /a/ makes it a seed of its own.
    let (status, _) = crawl
        .app
        .patch(&crawl.url(""), json!({ "always_scan": ["/", "/a/"] }))
        .await;
    assert_eq!(status, StatusCode::OK);

    crawl.web.page("/", "Start", &[]);
    crawl.next_day().await;
    crawl.run().await;

    assert_eq!(crawl.paths().await, ["/", "/a/", "/a/1/"]);
    assert_eq!(
        crawl.pages().await["/a/"]["source"],
        json!({ "kind": "seed" })
    );
}

// --- redirects ------------------------------------------------------------

#[tokio::test]
async fn redirects_are_recorded_and_their_target_becomes_a_page() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/alt", "/raus"]);
    crawl.web.set("/alt", Reply::redirect(301, "/neu/"));
    crawl.web.page("/neu/", "Neu", &[]);
    crawl
        .web
        .set("/raus", Reply::redirect(302, "https://elsewhere.example/x"));

    crawl.run().await;
    let pages = crawl.pages().await;
    assert_eq!(pages.len(), 4);

    let old = &pages["/alt"];
    assert_eq!(old["status"], 301);
    assert_eq!(old["redirect_to"], format!("{}/neu/", crawl.web.origin));
    assert_eq!(
        pages["/neu/"]["source"],
        json!({ "kind": "redirect", "page_id": old["id"], "path": "/alt" })
    );
    assert_eq!(pages["/neu/"]["status"], 200);

    // A redirect to another origin is recorded but not followed.
    assert_eq!(pages["/raus"]["redirect_to"], "https://elsewhere.example/x");

    // The redirect now points somewhere else: the old target is scrapped.
    crawl.web.set("/alt", Reply::redirect(301, "/neuer/"));
    crawl.web.page("/neuer/", "Neuer", &[]);
    crawl.next_day().await;
    crawl.run().await;
    assert_eq!(crawl.paths().await, ["/", "/alt", "/neuer/", "/raus"]);
}

#[tokio::test]
async fn a_redirect_loop_ends() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/x"]);
    crawl.web.set("/x", Reply::redirect(302, "/y"));
    crawl.web.set("/y", Reply::redirect(302, "/x"));

    let scanned = crawl.run().await;
    assert_eq!(scanned, ["/", "/x", "/y"]);
}

// --- faults, retries and throttling ---------------------------------------

#[tokio::test]
async fn a_server_error_is_retried_before_it_counts() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/wackelig/"]);
    crawl.web.set("/wackelig/", Reply::status(503));

    crawl.run().await;
    let page = crawl.pages().await["/wackelig/"].clone();
    assert_eq!(page["state"], "retrying");
    assert_eq!(page["status"], 503);
    assert!(page["last_scanned_at"].is_null(), "no finished scan yet");
    assert_eq!(crawl.list_paths("state=retrying").await, ["/wackelig/"]);
    assert_eq!(crawl.site().await["crawl"]["pages_retrying"], 1);

    // Nothing is known about the page yet, so it is not `ok` either.
    assert_eq!(page["tags"], json!([]));
    assert_eq!(crawl.list_paths("tag=ok").await, ["/"]);
    let tags = crawl.items("/tags").await;
    assert_eq!(tags[0]["tag"], "ok");
    assert_eq!(tags[0]["pages"], 1);

    // The page recovers before the retries are used up.
    crawl.web.page("/wackelig/", "Wieder da", &[]);
    crawl.next_day().await;
    crawl.run().await;
    let page = crawl.pages().await["/wackelig/"].clone();
    assert_eq!(page["tags"], json!(["ok"]));
    assert_eq!(page["state"], "done");
    assert_eq!(page["status"], 200);
    assert_eq!(page["title"], "Wieder da");
}

#[tokio::test]
async fn after_three_retries_the_error_is_the_result() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &[]);
    crawl.web.set("/", Reply::status(500));

    for attempt in 1..=3 {
        let (_, outcome) = crawl.scan_one().await.expect("due");
        assert!(
            matches!(outcome, ScanOutcome::Retry { .. }),
            "attempt {attempt}"
        );
        crawl.next_day().await;
    }
    let (_, outcome) = crawl.scan_one().await.expect("due");
    assert_eq!(outcome, ScanOutcome::Finished);

    let page = crawl.pages().await["/"].clone();
    assert_eq!(page["state"], "done");
    assert_eq!(page["status"], 500);
    assert!(page["last_scanned_at"].is_string());
    assert_eq!(crawl.web.request_count("/"), 4);

    // Three faults in a row slowed the site down.
    let site = crawl.site().await;
    assert_eq!(site["state"], "throttled");
    assert_eq!(site["crawl"]["pages_per_minute"], 300.0);
}

#[tokio::test]
async fn an_unreachable_site_is_a_fault_too() {
    let app = TestApp::new().await;
    // Nothing listens on port 9 of localhost.
    let id = app.create_site("http://127.0.0.1:9").await;
    let ctx = ScanContext {
        db: app.state.db.clone(),
        fetcher: Arc::new(Fetcher::new(&app.state.config).unwrap()),
        crawl_every_s: 86_400,
    };

    let (_, outcome) = worker::scan_next(&ctx, &app.state.crawler, id)
        .await
        .unwrap()
        .expect("due");
    assert!(matches!(outcome, ScanOutcome::Retry { .. }));

    let (_, list) = app.get(&format!("/api/v1/sites/{id}/pages")).await;
    let page = &list["items"][0];
    assert_eq!(page["state"], "retrying");
    assert_eq!(page["fetch_error"], "connect");
    assert!(page["status"].is_null());
}

#[tokio::test]
async fn rate_limiting_backs_the_site_off() {
    let crawl = Crawl::new().await;
    crawl
        .web
        .set("/", Reply::status(429).header("retry-after", "120"));

    let (_, outcome) = crawl.scan_one().await.expect("due");
    let ScanOutcome::Retry { at } = outcome else {
        panic!("expected a retry, got {outcome:?}");
    };
    let now = nachtwache::time::now();
    assert!((now + 110..=now + 121).contains(&at), "retry after ~120 s");

    let site = crawl.site().await;
    assert_eq!(site["state"], "throttled");
    assert!(site["crawl"]["throttled_until"].is_string());
}

#[tokio::test]
async fn a_stopped_site_is_not_scanned() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &[]);
    crawl.app.post_empty(&crawl.url("/stop")).await;

    assert!(crawl.run().await.is_empty());
    assert!(crawl.web.requests().is_empty());

    crawl.app.post_empty(&crawl.url("/start")).await;
    assert_eq!(crawl.run().await, ["/"]);
}

// --- priority -------------------------------------------------------------

#[tokio::test]
async fn an_explicit_page_rescan_goes_first() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/a/", "/b/", "/c/"]);
    for path in ["/a/", "/b/", "/c/"] {
        crawl.web.page(path, path, &[]);
    }
    crawl.run().await;
    let c_id = crawl.pages().await["/c/"]["id"].as_i64().unwrap();

    // The next crawl has reached all pages from the front page.
    crawl.next_day().await;
    assert_eq!(crawl.scan_one().await.unwrap().0, "/");
    let (status, page) = crawl
        .app
        .post_empty(&crawl.url(&format!("/pages/{c_id}/rescan")))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{page}");
    assert_eq!(page["state"], "queued");

    // The requested page, then the rest.
    assert_eq!(crawl.run().await, ["/c/", "/a/", "/b/"]);

    // Between two crawls only the requested page is scanned.
    crawl
        .app
        .post_empty(&crawl.url(&format!("/pages/{c_id}/rescan")))
        .await;
    assert_eq!(crawl.site().await["state"], "crawling");
    assert_eq!(crawl.run().await, ["/c/"]);
    assert_eq!(crawl.site().await["state"], "idle");

    let (status, _) = crawl
        .app
        .post_empty(&crawl.url("/pages/99999/rescan"))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_listed_pages_are_rescanned_first() {
    let crawl = Crawl::new().await;
    crawl
        .web
        .page("/", "Start", &["/a/", "/b/", "/news/1/", "/news/2/"]);
    for path in ["/a/", "/b/", "/news/1/", "/news/2/"] {
        crawl.web.page(path, path, &[]);
    }
    crawl.run().await;
    crawl.next_day().await;
    assert_eq!(crawl.scan_one().await.unwrap().0, "/");

    // The filters of the list say which pages; paging does not.
    let (status, body) = crawl
        .app
        .post_empty(&crawl.url("/pages/rescan?q=/news/&limit=1"))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["pages"], 2);
    assert_eq!(crawl.run().await, ["/news/1/", "/news/2/", "/a/", "/b/"]);

    let (status, body) = crawl
        .app
        .post_empty(&crawl.url("/pages/rescan?q=/nichts/"))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["pages"], 0);

    let (status, _) = crawl
        .app
        .post_empty(&crawl.url("/pages/rescan?status=kaputt"))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

// --- page endpoints -------------------------------------------------------

#[tokio::test]
async fn page_list_filters_and_detail() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/a/", "/weg/", "/alt"]);
    crawl.web.page("/a/", "A", &["/a/1/", "/a/2/"]);
    crawl.web.page("/a/1/", "A1", &[]);
    crawl.web.page("/a/2/", "A2", &[]);
    crawl.web.set("/alt", Reply::redirect(301, "/a/"));
    crawl.run().await;

    assert_eq!(crawl.list_paths("status=404").await, ["/weg/"]);
    assert_eq!(crawl.list_paths("status=4xx").await, ["/weg/"]);
    assert_eq!(crawl.list_paths("status=3xx").await, ["/alt"]);
    assert_eq!(crawl.list_paths("status=2xx").await.len(), 4);
    assert_eq!(crawl.list_paths("q=/a/").await, ["/a/", "/a/1/", "/a/2/"]);
    assert_eq!(crawl.list_paths("state=done").await.len(), 6);
    assert!(crawl.list_paths("state=queued").await.is_empty());
    assert!(crawl.list_paths("state=fetching").await.is_empty());
    // The missing page, and the start page that links to it and to a redirect.
    assert_eq!(crawl.list_paths("has_issues=true").await, ["/", "/weg/"]);
    assert_eq!(crawl.list_paths("has_issues=false").await.len(), 4);
    assert_eq!(crawl.list_paths("tag=ok").await.len(), 4);
    assert_eq!(crawl.list_paths("tag=not_found").await, ["/weg/"]);
    assert_eq!(crawl.list_paths("tag=broken_link").await, ["/"]);
    assert_eq!(crawl.list_paths("tag=redirect").await, ["/alt"]);
    assert_eq!(
        crawl.list_paths("tag=not_found&tag=redirect").await,
        ["/alt", "/weg/"]
    );
    assert_eq!(crawl.list_paths("severity=error").await, ["/", "/weg/"]);
    assert_eq!(crawl.list_paths("severity=warning").await, ["/"]);
    assert_eq!(crawl.list_paths("severity=info").await, ["/alt"]);
    assert_eq!(
        crawl.list_paths("sort=-open_errors&limit=2").await,
        ["/", "/weg/"]
    );
    assert!(crawl.list_paths("tag=noindex").await.is_empty());
    assert_eq!(
        crawl
            .list_paths("sort=-last_scanned_at&limit=1")
            .await
            .len(),
        1
    );

    let pages = crawl.pages().await;
    let a_id = pages["/a/"]["id"].as_i64().unwrap();
    assert_eq!(
        crawl.list_paths(&format!("source_page_id={a_id}")).await,
        ["/a/1/", "/a/2/"]
    );

    let (status, detail) = crawl.app.get(&crawl.url(&format!("/pages/{a_id}"))).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["path"], "/a/");
    assert_eq!(detail["children_count"], 2);
    assert_eq!(detail["ignored_issues"], 0);

    for query in [
        "status=abc",
        "status=9xx",
        "state=pending",
        "severity=fatal",
        "sort=x",
    ] {
        let (status, body) = crawl.app.get(&crawl.url(&format!("/pages?{query}"))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{query}: {body}");
    }

    let (status, _) = crawl.app.get(&crawl.url("/pages/99999")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = crawl.app.get("/api/v1/sites/99999/pages").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn pages_of_another_site_are_not_reachable_through_this_one() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &[]);
    crawl.run().await;
    let page_id = crawl.pages().await["/"]["id"].as_i64().unwrap();

    let other = crawl.app.create_site("https://other.example").await;
    let (status, _) = crawl
        .app
        .get(&format!("/api/v1/sites/{other}/pages/{page_id}"))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_site_is_crawling_from_the_start_of_a_crawl_to_its_end() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/a/", "/b/"]);
    crawl.web.page("/a/", "A", &[]);
    crawl.web.page("/b/", "B", &[]);

    let site = crawl.site().await;
    assert_eq!(site["state"], "crawling");
    assert_eq!(site["crawl"]["pages_new"], 1);

    // The front page is scanned; what it links to is new.
    crawl.scan_one().await;
    let site = crawl.site().await;
    assert_eq!(site["state"], "crawling");
    assert_eq!(site["crawl"]["pages_new"], 2);
    assert_eq!(site["crawl"]["pages_queued"], 2);
    assert!(site["crawl"]["started_at"].is_string());
    assert!(site["crawl"]["finished_at"].is_null());
    assert!(site["crawl"]["next_crawl_at"].is_null());

    crawl.run().await;
    let site = crawl.site().await;
    assert_eq!(site["state"], "idle");
    assert_eq!(site["crawl"]["pages_new"], 0);
    assert_eq!(site["crawl"]["last_pages"], 3);

    // The next crawl begins with the front page alone: the other pages wait
    // until it reaches them.
    crawl.next_day().await;
    assert_eq!(crawl.scan_one().await.unwrap().0, "/");
    let site = crawl.site().await;
    assert_eq!(site["state"], "crawling");
    assert_eq!(site["crawl"]["pages_new"], 0);
    assert_eq!(site["crawl"]["pages_queued"], 2);
    crawl.run().await;

    // A rescan begins a new crawl at once.
    let (_, site) = crawl.app.post_empty(&crawl.url("/rescan")).await;
    assert_eq!(site["state"], "crawling");
    assert_eq!(site["crawl"]["pages_queued"], 1);
    crawl.run().await;

    // Forgetting all pages starts over.
    let (_, site) = crawl
        .app
        .post(&crawl.url("/rescan"), json!({ "forget_pages": true }))
        .await;
    assert_eq!(site["state"], "crawling");
    assert_eq!(site["crawl"]["pages_total"], 1);
    assert_eq!(site["crawl"]["pages_new"], 1);
}

#[tokio::test]
async fn a_crawl_does_not_end_while_a_page_waits_for_a_retry() {
    let crawl = Crawl::new().await;
    crawl.web.set("/", Reply::status(503));

    crawl.run().await;
    let site = crawl.site().await;
    assert_eq!(site["crawl"]["pages_retrying"], 1);
    assert_eq!(site["crawl"]["pages_new"], 0);
    assert_eq!(site["state"], "crawling");
    assert!(site["crawl"]["finished_at"].is_null());

    // The retries run out; the answer is final and the crawl ends.
    for _ in 0..3 {
        crawl.next_day().await;
        crawl.run().await;
    }
    let site = crawl.site().await;
    assert_eq!(site["crawl"]["pages_retrying"], 0);
    assert_eq!(site["state"], "throttled");
    assert!(site["crawl"]["finished_at"].is_string());
}

#[tokio::test]
async fn a_page_the_crawl_does_not_reach_is_gone_at_its_end() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/a/", "/b/"]);
    crawl.web.page("/a/", "A", &["/c/"]);
    crawl.web.page("/b/", "B", &[]);
    crawl.web.page("/c/", "C", &[]);
    crawl.run().await;
    let a_id = crawl.page("/a/").await["id"].as_i64().unwrap();
    let c_id = crawl.page("/c/").await["id"].as_i64().unwrap();

    // The link to /c/ moves from /a/ to /b/, and /a/ is no longer linked.
    crawl.web.page("/", "Start", &["/b/"]);
    crawl.web.page("/b/", "B", &["/c/"]);
    crawl.next_day().await;

    // While the crawl runs, the pages it has not reached are still there.
    assert_eq!(crawl.scan_one().await.unwrap().0, "/");
    assert_eq!(crawl.paths().await, ["/", "/a/", "/b/", "/c/"]);

    // Only what is reached is requested.
    assert_eq!(crawl.run().await, ["/b/", "/c/"]);
    assert_eq!(crawl.paths().await, ["/", "/b/", "/c/"]);
    assert_eq!(crawl.site().await["crawl"]["last_pages"], 3);

    // /c/ is the page it was, found through another page now.
    let c = crawl.page("/c/").await;
    assert_eq!(c["id"], c_id);
    assert_eq!(c["source"]["path"], "/b/");
    let (status, _) = crawl.app.get(&crawl.url(&format!("/pages/{a_id}"))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

// --- the running crawler --------------------------------------------------

/// Polls until the site reports the wanted state.
async fn wait_for_state(crawl: &Crawl, wanted: &str) -> Value {
    for _ in 0..200 {
        let site = crawl.site().await;
        if site["state"] == wanted {
            return site;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("site never became {wanted}: {}", crawl.site().await);
}

#[tokio::test]
async fn the_crawler_works_through_a_site_on_its_own() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/a/", "/b/"]);
    crawl.web.page("/a/", "A", &["/c/"]);
    crawl.web.page("/b/", "B", &[]);
    crawl.web.page("/c/", "C", &[]);

    let crawler = Crawler::new(
        crawl.app.state.db.clone(),
        &crawl.app.state.config,
        crawl.app.state.crawler.clone(),
    )
    .unwrap();
    let running = tokio::spawn(crawler.run());

    let site = wait_for_state(&crawl, "idle").await;
    assert_eq!(site["crawl"]["pages_total"], 4);
    assert!(site["crawl"]["current_page"].is_null());
    assert_eq!(crawl.web.page_requests().len(), 4);

    // A rescan through the API wakes the idle crawler at once.
    let (status, _) = crawl.app.post_empty(&crawl.url("/rescan")).await;
    assert_eq!(status, StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(200)).await;
    wait_for_state(&crawl, "idle").await;
    assert_eq!(crawl.web.page_requests().len(), 8);

    // A stopped site is left alone, even when pages are due.
    crawl.app.post_empty(&crawl.url("/stop")).await;
    crawl.next_day().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(crawl.web.page_requests().len(), 8);

    running.abort();
}
