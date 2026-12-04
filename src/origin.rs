//! The origin a site is bound to: scheme, host and port, as browsers define it.

use url::Url;

/// A web origin such as `https://www.example.org` or `http://localhost:8080`.
///
/// Default ports are omitted and the host is lowercased, so two spellings of
/// the same origin compare equal.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Origin {
    serialized: String,
    host: String,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum OriginError {
    #[error("the URL is empty")]
    Empty,
    #[error("not a valid URL")]
    Invalid,
    #[error("only http and https URLs are supported")]
    UnsupportedScheme,
    #[error("the URL has no host")]
    NoHost,
}

impl Origin {
    /// Reduces any URL to its origin. Path, query, fragment and credentials are
    /// dropped. Input without a scheme (`example.org/page`) is read as `https://`.
    pub fn parse(input: &str) -> Result<Self, OriginError> {
        let input = input.trim();
        if input.is_empty() {
            return Err(OriginError::Empty);
        }

        let with_scheme = if input.contains("://") {
            input.to_owned()
        } else {
            format!("https://{input}")
        };
        let url = Url::parse(&with_scheme).map_err(|_| OriginError::Invalid)?;

        if !matches!(url.scheme(), "http" | "https") {
            return Err(OriginError::UnsupportedScheme);
        }
        let host = url
            .host_str()
            .filter(|h| !h.is_empty())
            .ok_or(OriginError::NoHost)?
            .to_owned();

        Ok(Self {
            serialized: url.origin().ascii_serialization(),
            host,
        })
    }

    /// The origin as a string, without a trailing slash.
    pub fn as_str(&self) -> &str {
        &self.serialized
    }

    /// The host part, used as the default name of a site.
    pub fn host(&self) -> &str {
        &self.host
    }
}

impl std::fmt::Display for Origin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.serialized)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin(input: &str) -> String {
        Origin::parse(input).unwrap().to_string()
    }

    #[test]
    fn bare_host_becomes_https() {
        assert_eq!(origin("example.org"), "https://example.org");
    }

    #[test]
    fn path_query_and_fragment_are_dropped() {
        assert_eq!(
            origin("example.org/some/page?x=1#top"),
            "https://example.org"
        );
        assert_eq!(
            origin("https://www.example.org/a/b/"),
            "https://www.example.org"
        );
    }

    #[test]
    fn http_is_kept() {
        assert_eq!(origin("http://example.org/"), "http://example.org");
    }

    #[test]
    fn non_default_port_is_kept_and_default_port_dropped() {
        assert_eq!(origin("localhost:8080"), "https://localhost:8080");
        assert_eq!(origin("https://example.org:443/x"), "https://example.org");
        assert_eq!(origin("http://example.org:80"), "http://example.org");
    }

    #[test]
    fn host_is_lowercased_and_credentials_dropped() {
        assert_eq!(
            origin("https://user:pw@WWW.Example.ORG/"),
            "https://www.example.org"
        );
    }

    #[test]
    fn surrounding_whitespace_is_ignored() {
        assert_eq!(origin("  example.org \n"), "https://example.org");
    }

    #[test]
    fn host_is_exposed() {
        assert_eq!(
            Origin::parse("https://www.example.org:8443/x")
                .unwrap()
                .host(),
            "www.example.org"
        );
    }

    #[test]
    fn invalid_input_is_rejected() {
        assert_eq!(Origin::parse(""), Err(OriginError::Empty));
        assert_eq!(Origin::parse("   "), Err(OriginError::Empty));
        assert_eq!(
            Origin::parse("ftp://example.org"),
            Err(OriginError::UnsupportedScheme)
        );
        assert_eq!(Origin::parse("https://"), Err(OriginError::Invalid));
        assert_eq!(Origin::parse("exa mple.org"), Err(OriginError::Invalid));
    }
}
