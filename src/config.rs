//! Installation settings. Sites and their settings live in the database.
//!
//! Sources, later ones win:
//! 1. built-in defaults
//! 2. `nachtwache.toml` in the working directory (or the file named by `NACHTWACHE_CONFIG`)
//! 3. `NACHTWACHE_*` environment variables, e.g. `NACHTWACHE_API_TOKENS`

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use figment::Figment;
use figment::providers::{Env, Format, Serialized, Toml};
use serde::{Deserialize, Deserializer, Serialize};

use crate::origin::Origin;

const ENV_PREFIX: &str = "NACHTWACHE_";
const DEFAULT_FILE: &str = "nachtwache.toml";
const DEFAULT_PORT: u16 = 8080;
const DATABASE_FILE: &str = "nachtwache.sqlite";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Address to listen on. Without it: `0.0.0.0:$PORT` if `PORT` is set
    /// (containers), otherwise `127.0.0.1:8080`.
    pub bind: Option<SocketAddr>,

    /// Bearer tokens accepted by the API. At least one is required.
    /// In the environment: a comma-separated list.
    #[serde(deserialize_with = "list_or_comma_separated")]
    pub api_tokens: Vec<String>,

    /// Directory for runtime data (the SQLite database).
    pub var_dir: PathBuf,

    /// Origins of browser clients on other domains (the admin frontend, if it
    /// is not served from the API's own domain). They may call the API from
    /// a page; everyone else is unaffected. In the environment: comma-separated.
    #[serde(deserialize_with = "list_or_comma_separated")]
    pub cors_origins: Vec<String>,

    /// Development only: a directory of static files (the admin frontend in
    /// `ui/`) that is served next to the API.
    pub static_dir: Option<PathBuf>,

    /// `User-Agent` of the crawler's requests.
    pub user_agent: String,
    /// Requests in flight at the same time, across all sites.
    pub max_concurrent_requests: usize,
    /// Ceiling on the requests per minute to one IP address, across all
    /// sites. Pacing is per site; this only bounds the sum when many sites
    /// of one server are crawled at once. 0 switches it off.
    pub per_ip_max_per_minute: u32,
    /// A request that takes longer than this many seconds counts as failed.
    pub request_timeout_s: u64,
    /// Bodies are read up to this size; the rest is cut off and the page gets
    /// a `page_too_large` warning. Counted on the decompressed body, not on
    /// the bytes on the wire. A number of bytes, or a text like `5M`.
    #[serde(deserialize_with = "crate::size::deserialize")]
    pub max_body_bytes: usize,
    /// Hours until a scanned page is due again.
    pub rescan_after_h: i64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind: None,
            api_tokens: Vec::new(),
            var_dir: PathBuf::from("var"),
            cors_origins: Vec::new(),
            static_dir: None,
            user_agent: concat!("nachtwache/", env!("CARGO_PKG_VERSION")).to_owned(),
            max_concurrent_requests: 16,
            per_ip_max_per_minute: 120,
            request_timeout_s: 30,
            max_body_bytes: 5 * 1024 * 1024,
            rescan_after_h: 24,
        }
    }
}

impl Config {
    /// Loads the configuration from the file and the environment.
    pub fn load() -> anyhow::Result<Self> {
        let file = std::env::var(format!("{ENV_PREFIX}CONFIG"))
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(DEFAULT_FILE));

        let config: Config = Figment::from(Serialized::defaults(Config::default()))
            .merge(Toml::file(&file))
            .merge(Env::prefixed(ENV_PREFIX).ignore(&["config"]))
            .extract()
            .context("invalid configuration")?;

        config.validate()?;
        Ok(config)
    }

    /// Checks what can't be expressed in the types.
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.api_tokens.is_empty() {
            bail!(
                "no API token configured: set NACHTWACHE_API_TOKENS or `api_tokens` in {DEFAULT_FILE}"
            );
        }
        if self.api_tokens.iter().any(|t| t.len() < 16) {
            bail!("API tokens must be at least 16 characters long");
        }
        for origin in &self.cors_origins {
            // An origin as a browser sends it: scheme, host and port, nothing after.
            match Origin::parse(origin) {
                Ok(parsed) if parsed.as_str() == origin => {}
                _ => bail!(
                    "cors_origins: `{origin}` is not an origin like https://admin.example.org"
                ),
            }
        }
        if let Some(dir) = &self.static_dir
            && !dir.is_dir()
        {
            bail!("static_dir: `{}` is not a directory", dir.display());
        }
        if self.max_concurrent_requests == 0 {
            bail!("max_concurrent_requests must be at least 1");
        }
        if self.request_timeout_s == 0 {
            bail!("request_timeout_s must be at least 1");
        }
        if self.rescan_after_h < 1 {
            bail!("rescan_after_h must be at least 1");
        }
        Ok(())
    }

    /// The address to listen on, see [`Config::bind`].
    pub fn bind_addr(&self) -> anyhow::Result<SocketAddr> {
        if let Some(addr) = self.bind {
            return Ok(addr);
        }
        match std::env::var("PORT") {
            Ok(port) => {
                let port: u16 = port.parse().context("PORT is not a valid port number")?;
                Ok(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port))
            }
            Err(_) => Ok(SocketAddr::new(
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                DEFAULT_PORT,
            )),
        }
    }

    /// Path of the SQLite database inside [`Config::var_dir`].
    pub fn database_path(&self) -> PathBuf {
        Path::new(&self.var_dir).join(DATABASE_FILE)
    }
}

/// Accepts `["a", "b"]` (TOML) as well as `"a,b"` (environment variable).
fn list_or_comma_separated<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum ListOrString {
        List(Vec<String>),
        String(String),
    }

    let values = match ListOrString::deserialize(deserializer)? {
        ListOrString::List(list) => list,
        ListOrString::String(s) => s.split(',').map(str::to_owned).collect(),
    };
    Ok(values
        .into_iter()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from_toml(toml: &str) -> Config {
        Figment::from(Serialized::defaults(Config::default()))
            .merge(Toml::string(toml))
            .extract()
            .unwrap()
    }

    #[test]
    fn tokens_from_list() {
        let config =
            from_toml(r#"api_tokens = ["first-token-0123456789", "second-token-0123456789"]"#);
        assert_eq!(config.api_tokens.len(), 2);
        assert!(config.validate().is_ok());
    }

    #[test]
    fn tokens_from_comma_separated_string() {
        let config =
            from_toml(r#"api_tokens = "first-token-0123456789, second-token-0123456789,""#);
        assert_eq!(
            config.api_tokens,
            ["first-token-0123456789", "second-token-0123456789"]
        );
    }

    #[test]
    fn missing_or_short_tokens_are_rejected() {
        assert!(Config::default().validate().is_err());
        assert!(from_toml(r#"api_tokens = ["short"]"#).validate().is_err());
    }

    #[test]
    fn the_body_limit_takes_a_number_or_a_size() {
        assert_eq!(Config::default().max_body_bytes, 5 * 1024 * 1024);
        assert_eq!(
            from_toml("max_body_bytes = 2000000").max_body_bytes,
            2_000_000
        );
        assert_eq!(
            from_toml(r#"max_body_bytes = "8M""#).max_body_bytes,
            8 * 1024 * 1024
        );
        assert_eq!(
            from_toml(r#"max_body_bytes = "512k""#).max_body_bytes,
            512 * 1024
        );
        let bad: Result<Config, _> = Figment::from(Serialized::defaults(Config::default()))
            .merge(Toml::string(r#"max_body_bytes = "large""#))
            .extract();
        assert!(bad.is_err());
    }

    #[test]
    fn cors_origins_must_be_plain_origins() {
        let with = |origins: &str| {
            from_toml(&format!(
                "api_tokens = [\"first-token-0123456789\"]\ncors_origins = {origins}"
            ))
        };
        assert!(with(r#"["https://admin.example.org"]"#).validate().is_ok());
        assert!(
            with(r#""https://a.example.org,http://localhost:5173""#)
                .validate()
                .is_ok()
        );
        for bad in [
            r#"["https://admin.example.org/"]"#,
            r#"["admin.example.org"]"#,
            r#"["*"]"#,
        ] {
            assert!(with(bad).validate().is_err(), "{bad}");
        }
    }

    #[test]
    fn database_is_inside_var_dir() {
        let config = from_toml(r#"var_dir = "/data""#);
        assert_eq!(config.database_path(), Path::new("/data/nachtwache.sqlite"));
    }

    #[test]
    fn explicit_bind_wins() {
        let config = from_toml(r#"bind = "127.0.0.1:9000""#);
        assert_eq!(config.bind_addr().unwrap().port(), 9000);
    }
}
