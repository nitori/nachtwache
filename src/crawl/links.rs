//! Which URLs belong to a site, and what a page links to.
//!
//! A page is identified by its normalized path + query. Normalization decides
//! what counts as "the same page", so everything that stores or compares
//! paths goes through [`UrlRules`].

use std::collections::{BTreeSet, HashSet};

use regex::Regex;
use scraper::{ElementRef, Html, Selector};
use url::Url;

use crate::html::selector;
use crate::site::SiteSettings;

const MAX_TITLE_CHARS: usize = 300;

/// The link rules of one site: its origin, the query parameters that don't
/// make a different page, the patterns that are not crawled, and where its
/// paginations are.
#[derive(Debug, Clone)]
pub struct UrlRules {
    origin: Url,
    origin_key: String,
    ignored_params: Vec<NamePattern>,
    canonical_ignored_params: Vec<NamePattern>,
    excluded: Vec<Regex>,
    /// Wrappers whose links lead to the other pages of a list.
    pagination: Vec<Selector>,
}

/// A pattern for the name of a query parameter (`ignore_query_params`,
/// `canonical_ignore_params`).
#[derive(Debug, Clone)]
enum NamePattern {
    /// `name` or `=name`
    Equals(String),
    /// `^name`
    StartsWith(String),
    /// `~name`
    Contains(String),
}

impl NamePattern {
    fn parse(pattern: &str) -> Self {
        if let Some(start) = pattern.strip_prefix('^') {
            Self::StartsWith(start.to_owned())
        } else if let Some(part) = pattern.strip_prefix('~') {
            Self::Contains(part.to_owned())
        } else {
            Self::Equals(pattern.strip_prefix('=').unwrap_or(pattern).to_owned())
        }
    }

    fn matches(&self, name: &str) -> bool {
        match self {
            Self::Equals(exact) => name == exact,
            Self::StartsWith(start) => name.starts_with(start.as_str()),
            Self::Contains(part) => name.contains(part.as_str()),
        }
    }
}

/// Where a link leads, seen from the site.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A page of the site, as normalized path + query.
    Internal(String),
    /// A URL of the site that matches an exclude pattern.
    Excluded,
    /// Another origin.
    External,
    /// Not a web page: `mailto:`, `tel:`, `javascript:`, unparsable, …
    Unsupported,
}

impl UrlRules {
    /// Builds the rules of a site. Returns `None` if the stored origin is not
    /// a URL, which the API prevents. Invalid exclude patterns are skipped;
    /// they are rejected when settings are written.
    pub fn new(origin: &str, settings: &SiteSettings) -> Option<Self> {
        let origin = Url::parse(origin).ok()?;
        Some(Self {
            origin_key: origin.origin().ascii_serialization(),
            origin,
            ignored_params: settings
                .ignore_query_params
                .iter()
                .map(|p| NamePattern::parse(p))
                .collect(),
            canonical_ignored_params: settings
                .canonical_ignore_params
                .iter()
                .map(|p| NamePattern::parse(p))
                .collect(),
            excluded: settings
                .exclude_patterns
                .iter()
                .filter_map(|p| Regex::new(p).ok())
                .collect(),
            pagination: settings
                .pagination_selectors
                .iter()
                .filter_map(|s| Selector::parse(s).ok())
                .collect(),
        })
    }

    /// The absolute URL of a page of the site.
    pub fn page_url(&self, path: &str) -> Option<Url> {
        self.origin.join(path).ok()
    }

    /// Classifies a link found on `base` (the URL of the page it is on).
    pub fn resolve(&self, base: &Url, href: &str) -> Target {
        let href = href.trim();
        if href.is_empty() || href.starts_with('#') {
            return Target::Unsupported;
        }
        match base.join(href) {
            Ok(url) => self.classify(url),
            Err(_) => Target::Unsupported,
        }
    }

    /// Classifies an absolute URL.
    pub fn classify(&self, mut url: Url) -> Target {
        if !matches!(url.scheme(), "http" | "https") {
            return Target::Unsupported;
        }
        if url.origin().ascii_serialization() != self.origin_key {
            return Target::External;
        }

        url.set_fragment(None);
        self.strip_ignored_params(&mut url);

        let path = match url.query() {
            Some(query) => format!("{}?{}", url.path(), query),
            None => url.path().to_owned(),
        };
        if self.excluded.iter().any(|pattern| pattern.is_match(&path)) {
            return Target::Excluded;
        }
        Target::Internal(path)
    }

    /// A path + query as it is compared with a canonical URL: without the
    /// site's `canonical_ignore_params`. What is left stays as written.
    pub fn canonical_form(&self, path: &str) -> String {
        let Some((before, query)) = path.split_once('?') else {
            return path.to_owned();
        };
        let ignored = |part: &&str| {
            url::form_urlencoded::parse(part.as_bytes())
                .next()
                .is_some_and(|(name, _)| {
                    self.canonical_ignored_params
                        .iter()
                        .any(|pattern| pattern.matches(&name))
                })
        };
        let kept: Vec<&str> = query.split('&').filter(|part| !ignored(part)).collect();
        if kept.is_empty() {
            before.to_owned()
        } else {
            format!("{before}?{}", kept.join("&"))
        }
    }

    /// Removes ignored parameters. A query without any is left exactly as it
    /// was written, so its encoding is not changed needlessly.
    fn strip_ignored_params(&self, url: &mut Url) {
        let Some(query) = url.query() else { return };
        if query.is_empty() {
            url.set_query(None);
            return;
        }
        if self.ignored_params.is_empty() {
            return;
        }

        let is_ignored = |name: &str| self.ignored_params.iter().any(|p| p.matches(name));
        if !url.query_pairs().any(|(name, _)| is_ignored(&name)) {
            return;
        }

        let kept: Vec<(String, String)> = url
            .query_pairs()
            .filter(|(name, _)| !is_ignored(name))
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect();
        if kept.is_empty() {
            url.set_query(None);
        } else {
            url.query_pairs_mut().clear().extend_pairs(kept);
        }
    }
}

/// What the crawler takes from an HTML page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageLinks {
    pub title: Option<String>,
    /// Paths of the site's own pages this page links to, without itself.
    pub internal: BTreeSet<String>,
    /// Paths that are only linked inside a pagination: the other pages of a
    /// list. In the order of the document, each once, none of `internal`.
    pub pagination: Vec<String>,
}

/// How many pagination links of a page are followed. With the page itself
/// that makes three pages of a list.
pub const MAX_PAGINATION_LINKS: usize = 2;

/// Extracts the title and the internal links of an HTML document.
///
/// `page_url` is the URL the document was fetched from; a `<base href>` in
/// the document takes its place for resolving relative links.
pub fn extract(document: &Html, page_url: &Url, rules: &UrlRules) -> PageLinks {
    let base = base_url(document, page_url);
    let own_path = match rules.classify(page_url.clone()) {
        Target::Internal(path) => Some(path),
        _ => None,
    };

    let wrappers: HashSet<_> = rules
        .pagination
        .iter()
        .flat_map(|selector| document.select(selector))
        .map(|wrapper| wrapper.id())
        .collect();
    let in_pagination = |anchor: &ElementRef<'_>| {
        !wrappers.is_empty()
            && (wrappers.contains(&anchor.id())
                || anchor.ancestors().any(|node| wrappers.contains(&node.id())))
    };

    let mut internal = BTreeSet::new();
    let mut pagination = Vec::new();
    for anchor in document.select(selector("a[href], area[href]")) {
        let Some(href) = anchor.value().attr("href") else {
            continue;
        };
        if let Target::Internal(path) = rules.resolve(&base, href)
            && Some(&path) != own_path.as_ref()
        {
            if in_pagination(&anchor) {
                if !pagination.contains(&path) {
                    pagination.push(path);
                }
            } else {
                internal.insert(path);
            }
        }
    }
    // A page that is also linked like any other is not just a page of a list.
    pagination.retain(|path| !internal.contains(path));

    PageLinks {
        title: title(document),
        internal,
        pagination,
    }
}

fn base_url(document: &Html, page_url: &Url) -> Url {
    document
        .select(selector("base[href]"))
        .next()
        .and_then(|base| base.value().attr("href"))
        .and_then(|href| page_url.join(href.trim()).ok())
        .unwrap_or_else(|| page_url.clone())
}

fn title(document: &Html) -> Option<String> {
    let element = document.select(selector("title")).next()?;
    let text: String = element.text().collect();
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    Some(collapsed.chars().take(MAX_TITLE_CHARS).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules_with(ignore: &[&str], exclude: &[&str]) -> UrlRules {
        let settings = SiteSettings {
            ignore_query_params: ignore.iter().map(|s| (*s).to_owned()).collect(),
            exclude_patterns: exclude.iter().map(|s| (*s).to_owned()).collect(),
            ..SiteSettings::default()
        };
        UrlRules::new("https://www.example.org", &settings).unwrap()
    }

    fn rules() -> UrlRules {
        rules_with(&[], &[])
    }

    fn resolve(rules: &UrlRules, href: &str) -> Target {
        let base = Url::parse("https://www.example.org/produkte/liste.html").unwrap();
        rules.resolve(&base, href)
    }

    fn internal(path: &str) -> Target {
        Target::Internal(path.to_owned())
    }

    #[test]
    fn relative_and_absolute_links_are_resolved() {
        let r = rules();
        assert_eq!(resolve(&r, "/kontakt/"), internal("/kontakt/"));
        assert_eq!(resolve(&r, "alpha.html"), internal("/produkte/alpha.html"));
        assert_eq!(resolve(&r, "../"), internal("/"));
        assert_eq!(
            resolve(&r, "?page=2"),
            internal("/produkte/liste.html?page=2")
        );
        assert_eq!(
            resolve(&r, "https://www.example.org/a/b?x=1"),
            internal("/a/b?x=1")
        );
        assert_eq!(resolve(&r, "//www.example.org/c"), internal("/c"));
        assert_eq!(resolve(&r, "https://www.example.org"), internal("/"));
    }

    #[test]
    fn fragments_are_dropped() {
        let r = rules();
        assert_eq!(resolve(&r, "/a/#section"), internal("/a/"));
        assert_eq!(resolve(&r, "#top"), Target::Unsupported);
    }

    #[test]
    fn other_origins_are_external() {
        let r = rules();
        for href in [
            "https://example.org/",
            "http://www.example.org/",
            "https://www.example.org:8443/",
            "https://other.example/",
        ] {
            assert_eq!(resolve(&r, href), Target::External, "{href}");
        }
    }

    #[test]
    fn non_web_links_are_unsupported() {
        let r = rules();
        for href in [
            "mailto:a@example.org",
            "tel:+491234",
            "javascript:void(0)",
            "t3://page?uid=42",
            "",
            "   ",
        ] {
            assert_eq!(resolve(&r, href), Target::Unsupported, "{href:?}");
        }
    }

    #[test]
    fn ignored_query_parameters_are_removed() {
        let r = rules_with(&["^utm_", "fbclid"], &[]);
        assert_eq!(
            resolve(&r, "/a/?utm_source=x&page=2&fbclid=abc&utm_medium=y"),
            internal("/a/?page=2")
        );
        assert_eq!(resolve(&r, "/a/?utm_source=x"), internal("/a/"));
        assert_eq!(resolve(&r, "/a/?"), internal("/a/"));
        // Only the exact name or the prefix matches.
        assert_eq!(resolve(&r, "/a/?fbclid2=1"), internal("/a/?fbclid2=1"));
    }

    #[test]
    fn a_query_without_ignored_parameters_is_left_as_written() {
        let r = rules_with(&["^utm_"], &[]);
        assert_eq!(
            resolve(&r, "/suche?q=a%20b&x=%C3%A4"),
            internal("/suche?q=a%20b&x=%C3%A4")
        );
    }

    #[test]
    fn excluded_patterns_match_path_and_query() {
        let r = rules_with(&[], &["^/suche/", "[?&]tx_solr"]);
        assert_eq!(resolve(&r, "/suche/?q=x"), Target::Excluded);
        assert_eq!(resolve(&r, "/a/?tx_solr[q]=x"), Target::Excluded);
        assert_eq!(resolve(&r, "/a/suche/"), internal("/a/suche/"));
    }

    fn extract_from(html: &str, rules: &UrlRules) -> PageLinks {
        let url = Url::parse("https://www.example.org/produkte/").unwrap();
        extract(&Html::parse_document(html), &url, rules)
    }

    #[test]
    fn extracts_internal_links_once_each() {
        let links = extract_from(
            r##"<html><head><title>  Produkte
                 –  Example </title></head><body>
                <a href="/kontakt/">Kontakt</a>
                <a href="/kontakt/#form">Formular</a>
                <a href="alpha/">Alpha</a>
                <a href="https://other.example/">Extern</a>
                <a href="mailto:a@example.org">Mail</a>
                <a href="#top">Top</a>
                <a href="/produkte/">Diese Seite</a>
                <a>ohne href</a>
                <map><area href="/karte/"></map>
                </body></html>"##,
            &rules(),
        );
        assert_eq!(links.title.as_deref(), Some("Produkte – Example"));
        assert_eq!(
            links.internal.into_iter().collect::<Vec<_>>(),
            ["/karte/", "/kontakt/", "/produkte/alpha/"]
        );
    }

    #[test]
    fn base_href_changes_how_relative_links_resolve() {
        let links = extract_from(
            r#"<head><base href="/shop/"></head><a href="artikel-1/">A</a>"#,
            &rules(),
        );
        assert_eq!(
            links.internal.into_iter().collect::<Vec<_>>(),
            ["/shop/artikel-1/"]
        );
    }

    #[test]
    fn a_page_without_title_or_links_is_empty() {
        let links = extract_from("<p>nichts</p>", &rules());
        assert_eq!(links, PageLinks::default());
        assert_eq!(extract_from("<title> </title>", &rules()).title, None);
    }

    #[test]
    fn links_in_a_pagination_are_kept_apart() {
        // Drawn twice, above and below the list, as many lists do.
        let pager = r#"<ul class="pagination">
                <li class="active"><a href="/produkte/">1</a></li>
                <li><a href="/produkte/seite/2">2</a></li>
                <li><a href="/produkte/seite/3">3</a></li>
                <li><a href="/produkte/seite/9">9</a></li>
                <li><a href="/produkte/seite/2">weiter</a></li>
                <li><a href="/kontakt/">Kontakt</a></li>
            </ul>"#;
        let html = format!(
            r#"<html><body>{pager}
                <a href="/produkte/alpha/">Alpha</a>
                <a href="/kontakt/">Kontakt</a>
                {pager}</body></html>"#
        );
        let links = extract_from(&html, &rules());

        // In the order of the document, each once, without the page itself.
        assert_eq!(
            links.pagination,
            [
                "/produkte/seite/2",
                "/produkte/seite/3",
                "/produkte/seite/9"
            ]
        );
        // A page that is also linked outside is an ordinary link.
        assert_eq!(
            links.internal,
            BTreeSet::from(["/produkte/alpha/".to_owned(), "/kontakt/".to_owned()])
        );
    }

    #[test]
    fn the_sites_selectors_say_what_a_pagination_is() {
        let html = r#"<html><body>
            <nav class="seiten"><ol><li><a href="/a/2">2</a></li></ol></nav>
            <a class="seite" href="/a/3">3</a>
            <ul class="pagination"><li><a href="/a/4">4</a></li></ul>
            </body></html>"#;

        // The wrapper may be any ancestor, or the link itself.
        let settings = SiteSettings {
            pagination_selectors: vec!["nav.seiten > ol".into(), "a.seite".into()],
            ..SiteSettings::default()
        };
        let r = UrlRules::new("https://www.example.org", &settings).unwrap();
        let links = extract_from(html, &r);
        assert_eq!(links.pagination, ["/a/2", "/a/3"]);
        assert_eq!(links.internal, BTreeSet::from(["/a/4".to_owned()]));

        // Without selectors every link is an ordinary one.
        let settings = SiteSettings {
            pagination_selectors: Vec::new(),
            ..SiteSettings::default()
        };
        let r = UrlRules::new("https://www.example.org", &settings).unwrap();
        let links = extract_from(html, &r);
        assert!(links.pagination.is_empty());
        assert_eq!(links.internal.len(), 3);
    }

    #[test]
    fn the_canonical_form_leaves_out_the_sites_parameters() {
        let settings = SiteSettings {
            canonical_ignore_params: vec![
                "utm_source".into(),
                "=ref".into(),
                "^tx_spende[".into(),
                "~[tmp]".into(),
            ],
            ..SiteSettings::default()
        };
        let r = UrlRules::new("https://www.example.org", &settings).unwrap();

        assert_eq!(r.canonical_form("/a/"), "/a/");
        assert_eq!(r.canonical_form("/a/?utm_source=mail&ref=x"), "/a/");
        // A name is matched as a whole unless the pattern says otherwise.
        assert_eq!(
            r.canonical_form("/a/?utm_source_x=1&referrer=2"),
            "/a/?utm_source_x=1&referrer=2"
        );
        // Names are compared decoded; what stays keeps its spelling and order.
        assert_eq!(
            r.canonical_form("/a/?b=%C3%A4&tx_spende%5Bziel%5D=1&a=2&x[tmp]=3"),
            "/a/?b=%C3%A4&a=2"
        );
    }

    #[test]
    fn page_urls_are_built_from_the_origin() {
        let r = rules();
        assert_eq!(
            r.page_url("/a/?x=1").unwrap().as_str(),
            "https://www.example.org/a/?x=1"
        );
    }
}
