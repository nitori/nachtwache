//! Reports: what changed for the worse, as one email a day for all sites.
//! See `docs/plan.md`, section 11.
//!
//! Every site has a report that collects while the site is crawled: the
//! errors and warnings that were opened (`issues::sync`), the pages a crawl
//! no longer reached (`crawl::finish_if_done`), and the changes of its DNS
//! records (`dns::store`). Once a day [`run`] closes the reports with the
//! numbers the sites have at that moment and sends them in one email, also
//! on a day on which nothing is new.

pub mod mail;
pub mod text;

use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use jiff::ZonedDateTime;
use jiff::civil::Time;
use jiff::tz::TimeZone;
use sqlx::SqlitePool;

use crate::config::Config;
use crate::db;
use crate::time::{self, UnixSeconds};
use text::{Mail, SiteReport};

/// Days a closed report is kept.
const KEEP_DAYS: i64 = 90;
/// How often an email is tried, and the pause between two tries.
const SEND_ATTEMPTS: u32 = 4;
const SEND_RETRY_AFTER: Duration = Duration::from_secs(600);
/// Pause after the database failed, before the reports are closed again.
const ERROR_PAUSE: Duration = Duration::from_secs(600);

/// What an entry of a report is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    /// An error or a warning was opened (and is not ignored).
    IssueOpened,
    /// A crawl no longer reached a page that was fine before.
    PageGone,
    /// A DNS record of the site changed.
    DnsChanged,
}

impl EntryKind {
    pub const ALL: [EntryKind; 3] = [Self::IssueOpened, Self::PageGone, Self::DnsChanged];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::IssueOpened => "issue_opened",
            Self::PageGone => "page_gone",
            Self::DnsChanged => "dns_changed",
        }
    }
}

impl FromStr for EntryKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str() == s)
            .ok_or_else(|| format!("unknown kind of report entry `{s}`"))
    }
}

impl TryFrom<String> for EntryKind {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

/// A DNS change in one line: `example.org TXT: removed "a"; added "b"`.
pub fn dns_change(name: &str, record_type: &str, old: &[String], new: &[String]) -> String {
    let list = |values: Vec<&String>| {
        values
            .iter()
            .map(|value| format!("\"{value}\""))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let removed: Vec<_> = old.iter().filter(|value| !new.contains(value)).collect();
    let added: Vec<_> = new.iter().filter(|value| !old.contains(value)).collect();
    let mut parts = Vec::new();
    if !removed.is_empty() {
        parts.push(format!("removed {}", list(removed)));
    }
    if !added.is_empty() {
        parts.push(format!("added {}", list(added)));
    }
    format!("{name} {record_type}: {}", parts.join("; "))
}

/// Reads a time of day as people write it: `8:00`, `07:30`.
pub fn parse_time(value: &str) -> Option<Time> {
    let (hour, minute) = value.trim().split_once(':')?;
    if minute.len() != 2 {
        return None;
    }
    Time::new(hour.parse().ok()?, minute.parse().ok()?, 0, 0).ok()
}

/// The next time after `now` at which the clock shows `at`.
pub fn next_run(now: &ZonedDateTime, at: Time) -> Result<ZonedDateTime, jiff::Error> {
    let zone = now.time_zone();
    let today = now.date().to_datetime(at).to_zoned_datetime(zone.clone())?;
    if today > *now {
        return Ok(today);
    }
    now.date()
        .tomorrow()?
        .to_datetime(at)
        .to_zoned_datetime(zone.clone())
}

/// When the next report goes out by the configuration. `None` if its time
/// or time zone cannot be read.
pub fn next_report_at(config: &Config) -> Option<UnixSeconds> {
    let at = parse_time(&config.report_time)?;
    let zone = TimeZone::get(&config.report_timezone).ok()?;
    let now = ZonedDateTime::now().with_time_zone(zone);
    Some(next_run(&now, at).ok()?.timestamp().as_second())
}

/// Closes the reports of all sites and puts them into one email: what is
/// new on each site, and the numbers of all of them. `None` only if there
/// is no site. What happens from now on goes into the next reports.
pub async fn close(pool: &SqlitePool, now: UnixSeconds) -> sqlx::Result<Option<Mail>> {
    let mut tx = pool.begin().await?;
    if db::reports::close_open(&mut tx, now).await? == 0 {
        return Ok(None);
    }
    let reports = db::reports::closed_at(&mut tx, now).await?;
    let mut entries = db::reports::entries_closed_at(&mut tx, now).await?;
    let totals = db::reports::totals(&mut tx).await?;
    tx.commit().await?;

    let sites: Vec<SiteReport> = reports
        .into_iter()
        .map(|report| {
            let (own, rest) = std::mem::take(&mut entries)
                .into_iter()
                .partition(|entry| entry.report_id == report.id);
            entries = rest;
            SiteReport {
                report,
                entries: own,
            }
        })
        .collect();
    Ok(text::render(&sites, &totals))
}

/// Runs until the future is dropped: every day at the configured time, the
/// reports are closed and sent as one email. Without a sender and a
/// recipient they are closed all the same, and no email goes out.
pub async fn run(pool: SqlitePool, config: Arc<Config>) {
    let (Some(at), Ok(zone)) = (
        parse_time(&config.report_time),
        TimeZone::get(&config.report_timezone),
    ) else {
        // `Config::validate` has checked both.
        tracing::error!("invalid report time or time zone; no reports are sent");
        return;
    };
    let mailer = match mail::Mailer::from_config(&config) {
        Ok(mailer) => mailer,
        Err(err) => {
            tracing::error!(error = ?err, "invalid mail settings; no reports are sent");
            None
        }
    };
    if mailer.is_none() {
        tracing::info!("no sender or no recipient configured: reports are not sent by email");
    }

    loop {
        let now = ZonedDateTime::now().with_time_zone(zone.clone());
        let next = match next_run(&now, at) {
            Ok(next) => next,
            Err(err) => {
                tracing::error!(error = %err, "cannot work out the time of the next report");
                return;
            }
        };
        tracing::debug!(at = %next, "next report");
        let wait = next.timestamp().as_second() - now.timestamp().as_second();
        tokio::time::sleep(Duration::from_secs(u64::try_from(wait).unwrap_or(0) + 1)).await;

        let mail = loop {
            match close(&pool, time::now()).await {
                Ok(mail) => break mail,
                Err(err) => {
                    tracing::error!(error = ?err, "cannot close the reports");
                    tokio::time::sleep(ERROR_PAUSE).await;
                }
            }
        };
        match (mail, &mailer) {
            (None, _) => tracing::debug!("no sites, no report"),
            (Some(_), None) => {}
            (Some(mail), Some(mailer)) => send(mailer, &mail).await,
        }
        if let Err(err) = db::reports::prune(&pool, time::now() - KEEP_DAYS * 86_400).await {
            tracing::error!(error = ?err, "cannot delete old reports");
        }
    }
}

/// Sends the email, with a few tries if it is not taken.
async fn send(mailer: &mail::Mailer, mail: &Mail) {
    for attempt in 1..=SEND_ATTEMPTS {
        match mailer.send(mail).await {
            Ok(()) => {
                tracing::info!(subject = %mail.subject, "report sent");
                return;
            }
            Err(err) if attempt < SEND_ATTEMPTS => {
                tracing::warn!(error = ?err, attempt, "cannot send the report, trying again");
                tokio::time::sleep(SEND_RETRY_AFTER).await;
            }
            Err(err) => {
                tracing::error!(error = ?err, "cannot send the report; it is not sent");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn a_dns_change_names_what_went_and_what_came() {
        assert_eq!(
            dns_change(
                "example.org",
                "TXT",
                &values(&["v=spf1 -all", "keep"]),
                &values(&["keep", "v=spf1 include:x -all"]),
            ),
            r#"example.org TXT: removed "v=spf1 -all"; added "v=spf1 include:x -all""#
        );
        assert_eq!(
            dns_change("www.example.org", "AAAA", &values(&["2001:db8::1"]), &[]),
            r#"www.example.org AAAA: removed "2001:db8::1""#
        );
    }

    #[test]
    fn the_time_of_day_is_read_with_or_without_a_leading_zero() {
        assert_eq!(parse_time("8:00"), Some(Time::constant(8, 0, 0, 0)));
        assert_eq!(parse_time("07:30"), Some(Time::constant(7, 30, 0, 0)));
        for bad in ["", "8", "8:0", "24:00", "8:60", "eight"] {
            assert_eq!(parse_time(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_next_run_is_today_or_tomorrow() {
        let at = Time::constant(8, 0, 0, 0);
        let next = |now: &str| {
            let now: ZonedDateTime = now.parse().unwrap();
            next_run(&now, at).unwrap().to_string()
        };
        assert_eq!(
            next("2026-12-17T07:59:00+01:00[Europe/Berlin]"),
            "2026-12-17T08:00:00+01:00[Europe/Berlin]"
        );
        // At the time itself the report has just gone out.
        assert_eq!(
            next("2026-12-17T08:00:00+01:00[Europe/Berlin]"),
            "2026-12-18T08:00:00+01:00[Europe/Berlin]"
        );
        // Across the change to summer time the clock still shows 8:00.
        assert_eq!(
            next("2027-03-27T12:00:00+01:00[Europe/Berlin]"),
            "2027-03-28T08:00:00+02:00[Europe/Berlin]"
        );
    }
}
