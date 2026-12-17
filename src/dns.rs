//! DNS tracking: about once a day the records of each site's host and of its
//! registrable domain are looked up, and every change is kept. See
//! `docs/plan.md`, section "DNS tracking".
//!
//! Which names and types are asked for, and how an answer is written down,
//! are pure functions here. The lookups themselves go through the resolvers
//! the system is configured with.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use hickory_resolver::TokioResolver;
use hickory_resolver::net::{DnsError, NetError};
use hickory_resolver::proto::rr::{RData, RecordType};
use sqlx::SqlitePool;
use tokio::sync::Notify;
use url::Url;

use crate::db;
use crate::db::reports::NewEntry;
use crate::report::{self, EntryKind};
use crate::time::{self, UnixSeconds};

/// Seconds between two lookups of a site's records.
const CHECK_EVERY_S: i64 = 24 * 3600;
/// Seconds until the next lookups for a site if one got no answer.
const RETRY_AFTER_S: i64 = 3600;
/// How often the task looks for sites that are due without being asked.
const POLL_EVERY: Duration = Duration::from_secs(60);
/// Longest wait for one answer.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(10);

/// The types that are tracked for a host and its domain.
pub const HOST_TYPES: [&str; 6] = ["A", "AAAA", "CNAME", "MX", "NS", "TXT"];

/// One question: a name and the record types to look up for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub name: String,
    pub record_types: &'static [&'static str],
}

/// What one lookup found: the values of one name and type, sorted. Empty if
/// there is no such record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    pub name: String,
    pub record_type: &'static str,
    pub values: Vec<String>,
}

/// The names and types to look up for a site with this origin:
///
/// - the host of the origin (`www.example.org`),
/// - its registrable domain (`example.org`), if that is another name,
/// - `_dmarc.` below the registrable domain, for the DMARC policy.
///
/// Nothing for an origin whose host is an IP address or has no dot.
pub fn questions(origin: &str) -> Vec<Question> {
    let Some(host) = Url::parse(origin)
        .ok()
        .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
    else {
        return Vec::new();
    };
    let host = host.trim_matches(['[', ']', '.']).to_owned();
    if host.parse::<IpAddr>().is_ok() || !host.contains('.') {
        return Vec::new();
    }

    // The part of the name that is registered: `example.org` for
    // `www.example.org`, `example.co.uk` for `shop.example.co.uk`.
    let domain = psl::domain_str(&host).unwrap_or(&host).to_owned();

    let mut questions = vec![Question {
        name: host.clone(),
        record_types: &HOST_TYPES,
    }];
    if domain != host {
        questions.push(Question {
            name: domain.clone(),
            record_types: &HOST_TYPES,
        });
    }
    questions.push(Question {
        name: format!("_dmarc.{domain}"),
        record_types: &["TXT"],
    });
    questions
}

/// How a record is written down, or `None` for a record of another type
/// (an answer for `A` also carries the `CNAME` that led to it).
fn value_of(record_type: &str, data: &RData) -> Option<String> {
    let host = |name: &hickory_resolver::proto::rr::Name| {
        name.to_utf8().trim_end_matches('.').to_ascii_lowercase()
    };
    match (record_type, data) {
        ("A", RData::A(address)) => Some(address.0.to_string()),
        ("AAAA", RData::AAAA(address)) => Some(address.0.to_string()),
        ("CNAME", RData::CNAME(target)) => Some(host(&target.0)),
        ("NS", RData::NS(server)) => Some(host(&server.0)),
        ("MX", RData::MX(mx)) => Some(format!("{} {}", mx.preference, host(&mx.exchange))),
        // A long text is sent in pieces of up to 255 bytes that belong together.
        ("TXT", RData::TXT(txt)) => Some(
            txt.txt_data
                .iter()
                .map(|piece| String::from_utf8_lossy(piece))
                .collect(),
        ),
        _ => None,
    }
}

/// The values of an answer, sorted and without duplicates, so that the order
/// in which a server lists them makes no difference.
fn normalize(mut values: Vec<String>) -> Vec<String> {
    values.sort();
    values.dedup();
    values
}

fn record_type_of(name: &str) -> RecordType {
    match name {
        "A" => RecordType::A,
        "AAAA" => RecordType::AAAA,
        "CNAME" => RecordType::CNAME,
        "MX" => RecordType::MX,
        "NS" => RecordType::NS,
        _ => RecordType::TXT,
    }
}

/// Asks for one name and type. `None` if there was no answer (timeout, server
/// failure): that says nothing about the record and must not look like its
/// removal. "No such record" is an answer, the empty one.
async fn look_up(
    resolver: &TokioResolver,
    name: &str,
    record_type: &'static str,
) -> Option<Vec<String>> {
    // The final dot keeps the resolver from trying the system's search domains.
    let query = resolver.lookup(format!("{name}."), record_type_of(record_type));
    match tokio::time::timeout(LOOKUP_TIMEOUT, query).await {
        Ok(Ok(lookup)) => Some(normalize(
            lookup
                .answers()
                .iter()
                .filter_map(|record| value_of(record_type, &record.data))
                .collect(),
        )),
        Ok(Err(NetError::Dns(DnsError::NoRecordsFound(_)))) => Some(Vec::new()),
        Ok(Err(err)) => {
            tracing::debug!(name, record_type, error = %err, "DNS lookup failed");
            None
        }
        Err(_) => {
            tracing::debug!(name, record_type, "DNS lookup timed out");
            None
        }
    }
}

/// Stores what the lookups for a site found and sets the time of the next
/// ones. Every change is noted in the site's report as well. Returns the
/// number of changes.
pub async fn store(
    pool: &SqlitePool,
    site_id: i64,
    observations: &[Observation],
    next_check_at: UnixSeconds,
    now: UnixSeconds,
) -> sqlx::Result<u64> {
    let mut changes = 0;
    let mut tx = pool.begin().await?;
    // The site may have been deleted while its names were looked up.
    if !db::dns::set_next_check(&mut tx, site_id, Some(next_check_at)).await? {
        return Ok(0);
    }
    for seen in observations {
        let old = db::dns::record(
            &mut tx,
            site_id,
            &seen.name,
            seen.record_type,
            &seen.values,
            now,
        )
        .await?;
        if let Some(old) = old {
            changes += 1;
            let message = report::dns_change(&seen.name, seen.record_type, &old, &seen.values);
            let entry = NewEntry {
                kind: EntryKind::DnsChanged,
                path: None,
                issue: None,
                message: &message,
            };
            db::reports::add_entry(&mut tx, site_id, &entry, now).await?;
        }
    }
    tx.commit().await?;
    Ok(changes)
}

/// Looks up the records of one site and stores them.
async fn check_site(
    pool: &SqlitePool,
    resolver: &TokioResolver,
    site: &db::dns::DueSite,
) -> sqlx::Result<()> {
    let mut observations = Vec::new();
    let mut unanswered = 0;
    for question in questions(&site.origin) {
        for &record_type in question.record_types {
            match look_up(resolver, &question.name, record_type).await {
                Some(values) => observations.push(Observation {
                    name: question.name.clone(),
                    record_type,
                    values,
                }),
                None => unanswered += 1,
            }
        }
    }

    let now = time::now();
    // What got no answer is asked again sooner than in a day.
    let next_check_at = now
        + if unanswered > 0 {
            RETRY_AFTER_S
        } else {
            CHECK_EVERY_S
        };
    let changes = store(pool, site.id, &observations, next_check_at, now).await?;
    tracing::debug!(
        site_id = site.id,
        changes,
        unanswered,
        "DNS records looked up"
    );
    if changes > 0 {
        tracing::info!(site_id = site.id, origin = %site.origin, changes, "DNS records changed");
    }
    Ok(())
}

/// Runs until the future is dropped: looks up the records of every site that
/// is due (development and staging sites are left out), then waits for the next one. `wake` ends a wait, after a site was
/// added or a lookup was asked for.
pub async fn run(pool: SqlitePool, wake: Arc<Notify>) {
    let resolver = match resolver() {
        Ok(resolver) => resolver,
        Err(err) => {
            tracing::error!(error = %err, "no DNS resolver; DNS records are not tracked");
            return;
        }
    };

    loop {
        match db::dns::due_sites(&pool, time::now()).await {
            Ok(sites) => {
                for site in sites {
                    if let Err(err) = check_site(&pool, &resolver, &site).await {
                        tracing::error!(site_id = site.id, error = ?err, "cannot store DNS records");
                    }
                }
            }
            Err(err) => tracing::error!(error = ?err, "cannot list sites for DNS lookups"),
        }
        tokio::select! {
            () = tokio::time::sleep(POLL_EVERY) => {}
            () = wake.notified() => {}
        }
    }
}

/// A resolver that asks the name servers the system is configured with and
/// remembers nothing: every lookup shows what is published now.
fn resolver() -> Result<TokioResolver, NetError> {
    let mut builder = TokioResolver::builder_tokio()?;
    let options = builder.options_mut();
    options.cache_size = 0;
    options.timeout = LOOKUP_TIMEOUT / 2;
    options.attempts = 2;
    builder.build()
}

#[cfg(test)]
mod tests {
    use hickory_resolver::proto::rr::Name;
    use hickory_resolver::proto::rr::rdata::{A, CNAME, MX, TXT};

    use super::*;

    fn names(origin: &str) -> Vec<(String, usize)> {
        questions(origin)
            .into_iter()
            .map(|question| (question.name, question.record_types.len()))
            .collect()
    }

    #[test]
    fn a_subdomain_is_looked_up_with_its_registrable_domain() {
        assert_eq!(
            names("https://www.example.org"),
            [
                ("www.example.org".to_owned(), 6),
                ("example.org".to_owned(), 6),
                ("_dmarc.example.org".to_owned(), 1),
            ]
        );
        // The registered part can have more than two labels.
        assert_eq!(
            names("https://shop.example.co.uk:8443"),
            [
                ("shop.example.co.uk".to_owned(), 6),
                ("example.co.uk".to_owned(), 6),
                ("_dmarc.example.co.uk".to_owned(), 1),
            ]
        );
    }

    #[test]
    fn a_registrable_domain_is_looked_up_once() {
        assert_eq!(
            names("https://example.org"),
            [
                ("example.org".to_owned(), 6),
                ("_dmarc.example.org".to_owned(), 1),
            ]
        );
    }

    #[test]
    fn addresses_and_local_names_have_no_records_to_track() {
        assert!(questions("http://127.0.0.1:8080").is_empty());
        assert!(questions("http://[::1]:8080").is_empty());
        assert!(questions("http://localhost:3000").is_empty());
        assert!(questions("not a url").is_empty());
    }

    #[test]
    fn records_are_written_down_the_same_way_every_time() {
        let name = |text: &str| Name::from_ascii(text).unwrap();
        assert_eq!(
            value_of("A", &RData::A(A::new(192, 0, 2, 1))).as_deref(),
            Some("192.0.2.1")
        );
        assert_eq!(
            value_of("CNAME", &RData::CNAME(CNAME(name("Host.Example.ORG.")))).as_deref(),
            Some("host.example.org")
        );
        assert_eq!(
            value_of("MX", &RData::MX(MX::new(10, name("mail.example.org.")))).as_deref(),
            Some("10 mail.example.org")
        );
        // The pieces of a long text are one value.
        let pieces = ["v=spf1 include:_spf.", "example.org -all"];
        let spf = TXT::try_new(pieces.into_iter().map(|piece| piece.as_bytes().to_vec())).unwrap();
        assert_eq!(
            value_of("TXT", &RData::TXT(spf)).as_deref(),
            Some("v=spf1 include:_spf.example.org -all")
        );
        // The CNAME on the way to an address is not an address.
        assert_eq!(
            value_of("A", &RData::CNAME(CNAME(name("x.example.org.")))),
            None
        );
    }

    /// Asks real name servers, so it needs a network: `cargo test -- --ignored`.
    #[tokio::test]
    #[ignore = "needs a network"]
    async fn real_records_are_found_and_missing_ones_are_an_empty_answer() {
        let resolver = resolver().unwrap();
        let addresses = look_up(&resolver, "example.org", "A").await.unwrap();
        assert!(!addresses.is_empty(), "{addresses:?}");
        let servers = look_up(&resolver, "example.org", "NS").await.unwrap();
        assert!(
            servers.iter().all(|server| !server.ends_with('.')),
            "{servers:?}"
        );
        let nothing = look_up(&resolver, "does-not-exist.example.org", "TXT").await;
        assert_eq!(nothing, Some(Vec::new()));
    }

    #[test]
    fn the_order_of_an_answer_makes_no_difference() {
        let values = vec!["b".to_owned(), "a".to_owned(), "b".to_owned()];
        assert_eq!(normalize(values), ["a", "b"]);
    }
}
