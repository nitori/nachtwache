//! A crawl setup for tests: the app, a local test website and a nachtwache
//! site pointing at it. Pages are scanned one by one without any waiting.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::http::StatusCode;
use nachtwache::crawl::fetch::Fetcher;
use nachtwache::crawl::scan::{ScanContext, ScanOutcome};
use nachtwache::crawl::worker;
use serde_json::{Value, json};

use super::TestApp;
use super::fixture_site::FixtureSite;

pub struct Crawl {
    pub app: TestApp,
    pub web: FixtureSite,
    pub site_id: i64,
    pub ctx: ScanContext,
}

impl Crawl {
    pub async fn new() -> Self {
        Self::with_site(json!({})).await
    }

    /// A site with the given settings.
    pub async fn with_settings(settings: Value) -> Self {
        Self::with_site(json!({ "settings": settings })).await
    }

    /// A site created from the given fields; the URL is filled in.
    pub async fn with_site(mut site: Value) -> Self {
        let app = TestApp::new().await;
        let web = FixtureSite::start().await;

        site["url"] = json!(web.origin);
        if site["settings"].is_null() {
            site["settings"] = json!({});
        }
        // The fastest rate, for the tests that let the crawler run by itself.
        if site["settings"]["pages_per_minute"].is_null() {
            site["settings"]["pages_per_minute"] = json!(600);
        }
        let (status, site) = app.post("/api/v1/sites", site).await;
        assert_eq!(status, StatusCode::CREATED, "{site}");

        let ctx = ScanContext {
            db: app.state.db.clone(),
            fetcher: Arc::new(Fetcher::new(&app.state.config).expect("fetcher")),
            crawl_every_s: 86_400,
        };
        Self {
            site_id: site["id"].as_i64().unwrap(),
            app,
            web,
            ctx,
        }
    }

    /// Scans until nothing is due: a whole crawl, if one is due. Returns the
    /// scanned paths in order.
    pub async fn run(&self) -> Vec<String> {
        let mut scanned = Vec::new();
        while let Some((page, _)) = self.scan_one().await {
            scanned.push(page);
            assert!(scanned.len() < 200, "the crawl does not come to an end");
        }
        scanned
    }

    pub async fn scan_one(&self) -> Option<(String, ScanOutcome)> {
        worker::scan_next(&self.ctx, &self.app.state.crawler, self.site_id)
            .await
            .expect("scan")
            .map(|(page, outcome)| (page.path, outcome))
    }

    /// Lets a day pass: the next crawl is due if the last one has ended, and
    /// the pages that wait for a retry are due. Retry counters stay.
    pub async fn next_day(&self) {
        sqlx::query("UPDATE sites SET crawl_started_at = crawl_started_at - 86400 WHERE id = ?")
            .bind(self.site_id)
            .execute(&self.app.state.db)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE pages SET next_scan_at = unixepoch()
              WHERE site_id = ? AND next_scan_at IS NOT NULL",
        )
        .bind(self.site_id)
        .execute(&self.app.state.db)
        .await
        .unwrap();
    }

    /// Lets a day pass and crawls the site again.
    pub async fn rerun(&self) -> Vec<String> {
        self.next_day().await;
        self.run().await
    }

    /// The API path of the site, with something appended.
    pub fn url(&self, suffix: &str) -> String {
        format!("/api/v1/sites/{}{suffix}", self.site_id)
    }

    pub async fn site(&self) -> Value {
        self.app.get(&self.url("")).await.1
    }

    /// The items of one of the site's lists, e.g. `/issues?kind=noindex`.
    pub async fn items(&self, list: &str) -> Vec<Value> {
        let (status, body) = self.app.get(&self.url(list)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["items"].as_array().unwrap().clone()
    }

    /// All pages of the site by path, the linked files included.
    pub async fn pages(&self) -> BTreeMap<String, Value> {
        self.items("/pages?limit=500&files=true")
            .await
            .into_iter()
            .map(|page| (page["path"].as_str().unwrap().to_owned(), page))
            .collect()
    }

    pub async fn page(&self, path: &str) -> Value {
        self.pages()
            .await
            .remove(path)
            .unwrap_or_else(|| panic!("no page {path}"))
    }

    pub async fn paths(&self) -> Vec<String> {
        self.pages().await.into_keys().collect()
    }

    pub async fn list_paths(&self, query: &str) -> Vec<String> {
        self.items(&format!("/pages?{query}"))
            .await
            .iter()
            .map(|page| page["path"].as_str().unwrap().to_owned())
            .collect()
    }

    /// The tags of the page at `path`.
    pub async fn tags(&self, path: &str) -> Vec<String> {
        self.page(path).await["tags"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tag| tag.as_str().unwrap().to_owned())
            .collect()
    }
}
