//! The shared machinery of every list endpoint: reading `limit`, `offset` and
//! filter parameters from the query, and wrapping the result in the common
//! envelope with `self` / `prev` / `next` links.

use std::str::FromStr;

use axum::extract::{FromRequestParts, OriginalUri};
use axum::http::request::Parts;
use serde::Serialize;
use url::form_urlencoded;

use super::error::{ApiError, ApiResult};

pub const DEFAULT_LIMIT: i64 = 50;
pub const MAX_LIMIT: i64 = 500;

/// The query of a list request: paging plus the filter parameters.
///
/// Used as an extractor. Handlers read their filters with [`ListQuery::one`],
/// [`ListQuery::all`] and friends, and finish with [`ListQuery::envelope`].
#[derive(Debug, Clone)]
pub struct ListQuery {
    pub limit: i64,
    pub offset: i64,
    /// Path of the request as the client sent it, e.g. `/api/v1/sites`.
    path: String,
    /// All query parameters except `limit` and `offset`, in request order.
    params: Vec<(String, String)>,
}

impl ListQuery {
    /// Builds a list query from a path and a raw query string.
    pub fn parse(path: &str, query: Option<&str>) -> ApiResult<Self> {
        let mut limit = DEFAULT_LIMIT;
        let mut offset = 0;
        let mut params = Vec::new();

        for (name, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
            match name.as_ref() {
                "limit" => {
                    let requested: i64 = parse_number("limit", &value)?;
                    if requested < 1 {
                        return Err(ApiError::field("limit", "must be at least 1"));
                    }
                    // Larger values are clamped, not rejected.
                    limit = requested.min(MAX_LIMIT);
                }
                "offset" => {
                    offset = parse_number("offset", &value)?;
                    if offset < 0 {
                        return Err(ApiError::field("offset", "must not be negative"));
                    }
                }
                _ => params.push((name.into_owned(), value.into_owned())),
            }
        }

        Ok(Self {
            limit,
            offset,
            path: path.to_owned(),
            params,
        })
    }

    /// The value of a parameter; the last one if it was given several times.
    pub fn one(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// All values of a parameter that may be given several times.
    pub fn all(&self, name: &str) -> Vec<&str> {
        self.params
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
            .collect()
    }

    /// A `true` / `false` parameter.
    pub fn bool(&self, name: &str) -> ApiResult<Option<bool>> {
        match self.one(name) {
            None => Ok(None),
            Some("true" | "1") => Ok(Some(true)),
            Some("false" | "0") => Ok(Some(false)),
            Some(_) => Err(ApiError::field(name, "must be `true` or `false`")),
        }
    }

    /// All values of a parameter, each parsed into `T`.
    pub fn parsed_all<T>(&self, name: &str) -> ApiResult<Vec<T>>
    where
        T: FromStr,
        T::Err: std::fmt::Display,
    {
        self.all(name)
            .into_iter()
            .map(|value| {
                value
                    .parse()
                    .map_err(|err: T::Err| ApiError::field(name, err.to_string()))
            })
            .collect()
    }

    /// Wraps one page of results in the common list envelope.
    pub fn envelope<T>(&self, items: Vec<T>, total: i64) -> Paginated<T> {
        let prev = (self.offset > 0).then(|| self.link((self.offset - self.limit).max(0)));
        let next = (self.offset + self.limit < total).then(|| self.link(self.offset + self.limit));
        Paginated {
            items,
            total,
            limit: self.limit,
            offset: self.offset,
            links: Links {
                this: self.link(self.offset),
                prev,
                next,
            },
        }
    }

    /// The request's own URL with another offset. Filters and sorting are kept.
    fn link(&self, offset: i64) -> String {
        let mut query = form_urlencoded::Serializer::new(String::new());
        for (name, value) in &self.params {
            query.append_pair(name, value);
        }
        query.append_pair("limit", &self.limit.to_string());
        query.append_pair("offset", &offset.to_string());
        format!("{}?{}", self.path, query.finish())
    }
}

fn parse_number(name: &str, value: &str) -> ApiResult<i64> {
    value
        .parse()
        .map_err(|_| ApiError::field(name, "must be a whole number"))
}

impl<S: Send + Sync> FromRequestParts<S> for ListQuery {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        // Inside a nested router `parts.uri` has lost its prefix; the links
        // need the path the client actually requested.
        let path = match OriginalUri::from_request_parts(parts, state).await {
            Ok(OriginalUri(uri)) => uri.path().to_owned(),
            Err(never) => match never {},
        };
        Self::parse(&path, parts.uri.query())
    }
}

/// The envelope every list endpoint returns.
#[derive(Debug, Clone, Serialize)]
pub struct Paginated<T> {
    pub items: Vec<T>,
    /// Number of items matching the filters, across all pages.
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
    pub links: Links,
}

/// Paths (without scheme and host) to this page and its neighbours.
#[derive(Debug, Clone, Serialize)]
pub struct Links {
    #[serde(rename = "self")]
    pub this: String,
    pub prev: Option<String>,
    pub next: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(raw: &str) -> ListQuery {
        ListQuery::parse("/api/v1/things", Some(raw)).unwrap()
    }

    #[test]
    fn defaults_apply_without_parameters() {
        let q = ListQuery::parse("/api/v1/things", None).unwrap();
        assert_eq!((q.limit, q.offset), (DEFAULT_LIMIT, 0));
    }

    #[test]
    fn limit_is_clamped_and_invalid_values_rejected() {
        assert_eq!(query("limit=100000").limit, MAX_LIMIT);
        for raw in ["limit=0", "limit=-5", "limit=abc", "offset=-1", "offset=x"] {
            assert!(
                ListQuery::parse("/x", Some(raw)).is_err(),
                "`{raw}` should be rejected"
            );
        }
    }

    #[test]
    fn filters_are_readable() {
        let q = query("state=idle&state=stopped&has_issues=true&q=a%20b&q=last");
        assert_eq!(q.all("state"), ["idle", "stopped"]);
        assert_eq!(q.bool("has_issues").unwrap(), Some(true));
        assert_eq!(q.bool("missing").unwrap(), None);
        assert_eq!(q.one("q"), Some("last"));
        assert!(query("has_issues=maybe").bool("has_issues").is_err());
    }

    #[test]
    fn middle_page_links_both_ways_and_keeps_filters() {
        let page = query("tag=noindex&q=a+b&limit=50&offset=50").envelope(vec![(); 50], 180);
        assert_eq!(
            page.links.this,
            "/api/v1/things?tag=noindex&q=a+b&limit=50&offset=50"
        );
        assert_eq!(
            page.links.prev.as_deref(),
            Some("/api/v1/things?tag=noindex&q=a+b&limit=50&offset=0")
        );
        assert_eq!(
            page.links.next.as_deref(),
            Some("/api/v1/things?tag=noindex&q=a+b&limit=50&offset=100")
        );
    }

    #[test]
    fn first_and_last_page_have_no_prev_or_next() {
        let first = query("limit=10").envelope(vec![(); 10], 25);
        assert!(first.links.prev.is_none());
        assert!(first.links.next.is_some());

        let last = query("limit=10&offset=20").envelope(vec![(); 5], 25);
        assert!(last.links.prev.is_some());
        assert!(last.links.next.is_none());

        let exact = query("limit=10&offset=10").envelope(vec![(); 10], 20);
        assert!(exact.links.next.is_none());
    }

    #[test]
    fn prev_never_goes_below_zero() {
        let page = query("limit=10&offset=3").envelope(vec![(); 10], 100);
        assert_eq!(
            page.links.prev.as_deref(),
            Some("/api/v1/things?limit=10&offset=0")
        );
    }

    #[test]
    fn links_carry_the_applied_limit() {
        let page = query("limit=9999").envelope(Vec::<()>::new(), 0);
        assert_eq!(page.links.this, "/api/v1/things?limit=500&offset=0");
        assert_eq!(page.limit, MAX_LIMIT);
    }

    #[test]
    fn envelope_serializes_self_link_under_its_name() {
        let json = serde_json::to_value(query("").envelope(vec![1, 2], 2)).unwrap();
        assert_eq!(json["links"]["self"], "/api/v1/things?limit=50&offset=0");
        assert!(json["links"]["prev"].is_null());
        assert_eq!(json["total"], 2);
    }
}
