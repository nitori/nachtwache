//! Turning the findings of a scan into issues: a new finding opens an issue,
//! a known one refreshes it, and an open issue that was not found again is
//! resolved. Ignore rules are applied on the way in. A newly opened error or
//! warning is noted in the site's report.

use sqlx::SqliteConnection;

use super::ignore::RuleSet;
use super::{Finding, Severity};
use crate::db;
use crate::db::issues::{Scope, SeenIssue};
use crate::db::reports::NewEntry;
use crate::report::EntryKind;
use crate::time::UnixSeconds;

/// A page that carries issues.
#[derive(Debug, Clone, Copy)]
pub struct Carrier<'a> {
    pub page_id: i64,
    /// Ignore rules match by path.
    pub path: &'a str,
}

/// What an issue is attached to.
#[derive(Debug, Clone, Copy)]
pub enum Holder<'a> {
    Page(Carrier<'a>),
    /// The site as a whole. Ignore rules don't reach these issues.
    Site,
}

/// Loads the ignore rules of a site.
pub async fn load_rules(conn: &mut SqliteConnection, site_id: i64) -> sqlx::Result<RuleSet> {
    Ok(RuleSet::new(
        &db::ignore_rules::for_site(conn, site_id).await?,
    ))
}

/// Stores what a scan found on the page itself. These findings are the
/// complete truth about the page: its other open issues are resolved.
pub async fn page_findings(
    conn: &mut SqliteConnection,
    rules: &RuleSet,
    site_id: i64,
    page: Carrier<'_>,
    findings: &[Finding],
    now: UnixSeconds,
) -> sqlx::Result<()> {
    let seen = store(
        conn,
        rules,
        site_id,
        Holder::Page(page),
        None,
        findings,
        now,
    )
    .await?;
    db::issues::resolve_unseen(conn, Scope::Page(page.page_id), &seen, now).await?;
    Ok(())
}

/// Stores what the scan of `target_page_id` says about the link that leads to
/// it. The findings go onto `source`: the page with that link, or the site if
/// a sitemap lists the target. Without a source (or without findings) the open
/// issues about links to the target are resolved.
///
/// Returns the pages whose issues changed. Besides the source that can be a
/// page that used to be the source.
pub async fn link_findings(
    conn: &mut SqliteConnection,
    rules: &RuleSet,
    site_id: i64,
    target_page_id: i64,
    source: Option<Holder<'_>>,
    findings: &[Finding],
    now: UnixSeconds,
) -> sqlx::Result<Vec<i64>> {
    let seen = match source {
        Some(source) => {
            store(
                conn,
                rules,
                site_id,
                source,
                Some(target_page_id),
                findings,
                now,
            )
            .await?
        }
        None => Vec::new(),
    };
    let mut touched =
        db::issues::resolve_unseen(conn, Scope::LinksTo(target_page_id), &seen, now).await?;
    if let Some(Holder::Page(source)) = source {
        touched.push(source.page_id);
    }
    Ok(touched)
}

/// Stores findings about the site as a whole. `decided` names the kinds the
/// caller has just made up its mind about: open site-level issues of those
/// kinds that are not among the findings are resolved. Kinds it could not
/// judge this time are left alone.
pub async fn site_findings(
    conn: &mut SqliteConnection,
    site_id: i64,
    decided: &[&str],
    findings: &[Finding],
    now: UnixSeconds,
) -> sqlx::Result<()> {
    let rules = RuleSet::default();
    let seen = store(conn, &rules, site_id, Holder::Site, None, findings, now).await?;
    let scope = Scope::Site {
        site_id,
        kinds: decided,
    };
    db::issues::resolve_unseen(conn, scope, &seen, now).await?;
    Ok(())
}

/// Opens or refreshes the issues for findings on one holder. Returns their ids.
async fn store(
    conn: &mut SqliteConnection,
    rules: &RuleSet,
    site_id: i64,
    holder: Holder<'_>,
    related_page_id: Option<i64>,
    findings: &[Finding],
    now: UnixSeconds,
) -> sqlx::Result<Vec<i64>> {
    let mut ids = Vec::with_capacity(findings.len());
    for finding in findings {
        let (page_id, path, ignore_rule_id) = match holder {
            Holder::Page(page) => (
                Some(page.page_id),
                Some(page.path),
                rules.matching(finding.kind, page.path, &finding.fingerprint),
            ),
            Holder::Site => (None, None, None),
        };
        let seen = SeenIssue {
            site_id,
            page_id,
            related_page_id,
            finding,
            ignore_rule_id,
        };
        let (id, opened) = db::issues::upsert(conn, &seen, now).await?;
        // A new problem that counts goes into the site's report.
        if opened && ignore_rule_id.is_none() && finding.severity != Severity::Info {
            let entry = NewEntry {
                kind: EntryKind::IssueOpened,
                path,
                issue: Some((id, finding.kind, finding.severity)),
                message: &finding.message,
            };
            db::reports::add_entry(conn, site_id, &entry, now).await?;
        }
        ids.push(id);
    }
    Ok(ids)
}

/// Applies the current ignore rules of a site to all its open issues. Called
/// after a rule was added or deleted, so that the change shows at once.
pub async fn reapply_rules(conn: &mut SqliteConnection, site_id: i64) -> sqlx::Result<()> {
    let rules = load_rules(conn, site_id).await?;
    for issue in db::issues::open_on_pages(conn, site_id).await? {
        let rule_id = rules.matching(&issue.kind, &issue.page_path, &issue.fingerprint);
        if rule_id != issue.ignore_rule_id || rule_id.is_some() != issue.ignored {
            db::issues::set_ignored(conn, issue.id, rule_id).await?;
        }
    }
    db::issues::refresh_page_counters(conn, site_id, None).await
}
