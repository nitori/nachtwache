//! The text of the report email. It is compact: a site with something new
//! lists it, with long lists cut; a site without is one line of numbers, and
//! the sites without any error or warning are only counted.

use std::fmt::Write;

use super::EntryKind;
use crate::db::reports::{EntryRow, ReportRow, Totals};

/// Lines of one kind that are listed per site; the rest is counted.
const MAX_LINES: usize = 10;
/// Characters of a message or a title that are shown.
const MAX_TEXT: usize = 160;

/// An email, ready to be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mail {
    pub subject: String,
    pub body: String,
}

/// The closed report of one site with its entries.
#[derive(Debug, Clone)]
pub struct SiteReport {
    pub report: ReportRow,
    pub entries: Vec<EntryRow>,
}

/// What a site's report has to say.
struct Section<'a> {
    report: &'a ReportRow,
    /// New errors, then new warnings, that are still open.
    issues: Vec<&'a EntryRow>,
    errors: usize,
    /// New issues that are resolved or ignored again by now.
    settled: usize,
    gone: Vec<&'a EntryRow>,
    dns: Vec<&'a EntryRow>,
}

impl<'a> Section<'a> {
    fn new(site: &'a SiteReport) -> Self {
        let of = |kind: EntryKind| site.entries.iter().filter(move |entry| entry.kind == kind);
        fn is_error(entry: &EntryRow) -> bool {
            entry.severity.as_deref() == Some("error")
        }
        let (mut issues, settled): (Vec<_>, Vec<_>) =
            of(EntryKind::IssueOpened).partition(|entry| entry.current);
        // Errors first; within a severity, in the order they were found.
        issues.sort_by_key(|entry| !is_error(entry));
        let errors = issues.iter().filter(|entry| is_error(entry)).count();
        Self {
            report: &site.report,
            errors,
            issues,
            settled: settled.len(),
            gone: of(EntryKind::PageGone).collect(),
            dns: of(EntryKind::DnsChanged).collect(),
        }
    }

    fn warnings(&self) -> usize {
        self.issues.len() - self.errors
    }

    fn is_empty(&self) -> bool {
        self.issues.is_empty() && self.gone.is_empty() && self.dns.is_empty()
    }
}

/// The email for the reports of all sites. `None` if there is no site.
pub fn render(sites: &[SiteReport], totals: &Totals) -> Option<Mail> {
    if sites.is_empty() {
        return None;
    }
    let (mut sections, quiet): (Vec<Section>, Vec<Section>) = sites
        .iter()
        .map(Section::new)
        .partition(|section| !section.is_empty());
    // The sites with the most new errors first; the rest stays by name.
    sections.sort_by_key(|section| std::cmp::Reverse(section.errors));

    let sum = |count: fn(&Section<'_>) -> usize| sections.iter().map(count).sum::<usize>();
    let parts = [
        counted(sum(|s| s.errors), "new error", "new errors"),
        counted(sum(|s| s.warnings()), "new warning", "new warnings"),
        counted(sum(|s| s.gone.len()), "page gone", "pages gone"),
        counted(sum(|s| s.dns.len()), "DNS change", "DNS changes"),
    ];
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    let subject = match sections.as_slice() {
        [] => format!(
            "nachtwache: nothing new, {} and {} open",
            plural(totals.errors, "error", "errors"),
            plural(totals.warnings, "warning", "warnings"),
        ),
        [one] => format!(
            "nachtwache: {} on {}",
            parts.join(", "),
            one.report.site_name
        ),
        many => format!("nachtwache: {} on {} sites", parts.join(", "), many.len()),
    };

    let mut body = String::new();
    for section in &sections {
        write_section(&mut body, section);
        body.push('\n');
    }
    if !quiet.is_empty() {
        write_quiet(&mut body, &quiet, !sections.is_empty());
        body.push('\n');
    }
    let _ = writeln!(
        body,
        "All {}: {}, {}, {}.",
        plural(totals.sites, "site", "sites"),
        plural(totals.pages, "page", "pages"),
        plural(totals.errors, "error", "errors"),
        plural(totals.warnings, "warning", "warnings"),
    );
    Some(Mail { subject, body })
}

/// The sites without anything new: one line for each that has open errors
/// or warnings, and the number of those that have none.
fn write_quiet(out: &mut String, quiet: &[Section], others: bool) {
    let _ = writeln!(
        out,
        "Nothing new on {}{}:",
        if others { "the other " } else { "" },
        plural(quiet.len() as i64, "site", "sites"),
    );
    let mut clean = 0;
    for section in quiet {
        let report = section.report;
        let (errors, warnings) = (report.errors.unwrap_or(0), report.warnings.unwrap_or(0));
        if errors == 0 && warnings == 0 {
            clean += 1;
            continue;
        }
        let _ = writeln!(
            out,
            "  {}: {}{}, {}{}{}",
            report.site_name,
            plural(errors, "error", "errors"),
            change(errors, report.previous_errors),
            plural(warnings, "warning", "warnings"),
            change(warnings, report.previous_warnings),
            crawl_note(report),
        );
    }
    if clean > 0 {
        let _ = writeln!(out, "  {clean} without errors and warnings");
    }
}

/// A site that is in the middle of a crawl says so: its numbers may still move.
fn crawl_note(report: &ReportRow) -> &'static str {
    if report.crawling {
        ", crawl running"
    } else {
        ""
    }
}

fn write_section(out: &mut String, section: &Section) {
    let report = section.report;
    if report.origin.contains(&report.site_name) {
        let _ = writeln!(out, "{}", report.origin);
    } else {
        let _ = writeln!(out, "{} ({})", report.site_name, report.origin);
    }
    if let (Some(pages), Some(errors), Some(warnings)) =
        (report.pages, report.errors, report.warnings)
    {
        let _ = writeln!(
            out,
            "  {}{}, {}{}, {}{}{}",
            plural(pages, "page", "pages"),
            change(pages, report.previous_pages),
            plural(errors, "error", "errors"),
            change(errors, report.previous_errors),
            plural(warnings, "warning", "warnings"),
            change(warnings, report.previous_warnings),
            crawl_note(report),
        );
    }

    if !section.issues.is_empty() {
        let counts = [
            counted(section.errors, "error", "errors"),
            counted(section.warnings(), "warning", "warnings"),
        ];
        let counts: Vec<String> = counts.into_iter().flatten().collect();
        let _ = writeln!(out, "  New issues: {}", counts.join(", "));
        write_lines(out, &section.issues, |entry| {
            format!(
                "{:<7}  {}  {}: {}",
                entry.severity.as_deref().unwrap_or(""),
                entry.path.as_deref().unwrap_or("(site)"),
                entry.issue_kind.as_deref().unwrap_or(""),
                short(&entry.message),
            )
        });
    }
    if section.settled > 0 && !section.issues.is_empty() {
        let _ = writeln!(out, "    ({} more came and went)", section.settled);
    }
    if !section.gone.is_empty() {
        let _ = writeln!(out, "  Pages gone: {}", section.gone.len());
        write_lines(out, &section.gone, |entry| {
            let path = entry.path.as_deref().unwrap_or("");
            match entry.message.as_str() {
                "" => path.to_owned(),
                title => format!("{path}  ({})", short(title)),
            }
        });
    }
    if !section.dns.is_empty() {
        let _ = writeln!(out, "  DNS changes: {}", section.dns.len());
        write_lines(out, &section.dns, |entry| short(&entry.message));
    }
}

/// The first lines of a list, and how many more there are.
fn write_lines(out: &mut String, entries: &[&EntryRow], line: impl Fn(&EntryRow) -> String) {
    for entry in entries.iter().take(MAX_LINES) {
        let _ = writeln!(out, "    {}", line(entry));
    }
    if entries.len() > MAX_LINES {
        let _ = writeln!(out, "    … and {} more", entries.len() - MAX_LINES);
    }
}

/// `3 pages`, `1 page`.
fn plural(n: i64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Like [`plural`], and nothing for none.
fn counted(n: usize, one: &str, many: &str) -> Option<String> {
    (n > 0).then(|| plural(n as i64, one, many))
}

/// ` (+2)` or ` (-3)` against the report before; nothing if nothing changed
/// or there was none.
fn change(now: i64, before: Option<i64>) -> String {
    match before.map(|before| now - before) {
        None | Some(0) => String::new(),
        Some(difference) => format!(" ({difference:+})"),
    }
}

/// A text in one line and not longer than [`MAX_TEXT`].
fn short(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= MAX_TEXT {
        return line;
    }
    let mut cut: String = line.chars().take(MAX_TEXT - 1).collect();
    cut.push('…');
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(name: &str, entries: Vec<EntryRow>) -> SiteReport {
        SiteReport {
            report: ReportRow {
                id: 1,
                site_id: 1,
                site_name: name.to_owned(),
                origin: format!("https://{name}"),
                pages: Some(40),
                errors: Some(3),
                warnings: Some(1),
                previous_pages: Some(42),
                previous_errors: Some(1),
                previous_warnings: Some(1),
                crawling: false,
            },
            entries,
        }
    }

    fn issue(severity: &str, path: Option<&str>, kind: &str, message: &str) -> EntryRow {
        EntryRow {
            report_id: 1,
            kind: EntryKind::IssueOpened,
            path: path.map(str::to_owned),
            issue_kind: Some(kind.to_owned()),
            severity: Some(severity.to_owned()),
            message: message.to_owned(),
            current: true,
        }
    }

    fn other(kind: EntryKind, path: Option<&str>, message: &str) -> EntryRow {
        EntryRow {
            report_id: 1,
            kind,
            path: path.map(str::to_owned),
            issue_kind: None,
            severity: None,
            message: message.to_owned(),
            current: true,
        }
    }

    const TOTALS: Totals = Totals {
        sites: 12,
        pages: 3400,
        errors: 9,
        warnings: 1,
    };

    #[test]
    fn a_day_without_anything_new_lists_the_numbers() {
        assert_eq!(render(&[], &TOTALS), None);

        // A problem that is solved again is nothing new by itself.
        let mut settled = issue("error", Some("/a"), "not_found", "The page returns 404");
        settled.current = false;
        let mut crawling = site("b.example.org", vec![]);
        crawling.report.crawling = true;
        let mut clean = site("c.example.org", vec![]);
        clean.report.errors = Some(0);
        clean.report.warnings = Some(0);
        let mail = render(
            &[site("a.example.org", vec![settled]), crawling, clean],
            &TOTALS,
        )
        .unwrap();
        assert_eq!(
            mail.subject,
            "nachtwache: nothing new, 9 errors and 1 warning open"
        );
        assert_eq!(
            mail.body,
            "\
Nothing new on 3 sites:
  a.example.org: 3 errors (+2), 1 warning
  b.example.org: 3 errors (+2), 1 warning, crawl running
  1 without errors and warnings

All 12 sites: 3400 pages, 9 errors, 1 warning.
"
        );
    }

    #[test]
    fn a_site_lists_what_is_new_and_the_rest_is_one_line() {
        let mut settled = issue("error", Some("/x"), "http_5xx", "The page returns 500");
        settled.current = false;
        let entries = vec![
            issue(
                "warning",
                Some("/imprint"),
                "noindex",
                "noindex in the meta tag",
            ),
            issue("error", Some("/old"), "not_found", "The page returns 404"),
            issue(
                "error",
                None,
                "site_unreachable",
                "None of the pages\n can be reached",
            ),
            settled,
            other(EntryKind::PageGone, Some("/team/miller"), "Mr Miller"),
            other(EntryKind::PageGone, Some("/file.pdf"), ""),
            other(
                EntryKind::DnsChanged,
                None,
                r#"example.org TXT: removed "a"; added "b""#,
            ),
        ];
        let mail = render(
            &[
                site("quiet.example.org", vec![]),
                site("a.example.org", entries),
            ],
            &TOTALS,
        )
        .unwrap();
        assert_eq!(
            mail.subject,
            "nachtwache: 2 new errors, 1 new warning, 2 pages gone, 1 DNS change on a.example.org"
        );
        assert_eq!(
            mail.body,
            "\
https://a.example.org
  40 pages (-2), 3 errors (+2), 1 warning
  New issues: 2 errors, 1 warning
    error    /old  not_found: The page returns 404
    error    (site)  site_unreachable: None of the pages can be reached
    warning  /imprint  noindex: noindex in the meta tag
    (1 more came and went)
  Pages gone: 2
    /team/miller  (Mr Miller)
    /file.pdf
  DNS changes: 1
    example.org TXT: removed \"a\"; added \"b\"

Nothing new on the other 1 site:
  quiet.example.org: 3 errors (+2), 1 warning

All 12 sites: 3400 pages, 9 errors, 1 warning.
"
        );
    }

    #[test]
    fn long_lists_are_cut_and_the_worst_site_comes_first() {
        let many = (0..14)
            .map(|n| issue("warning", Some(&format!("/{n}")), "noindex", "noindex"))
            .collect();
        let mut named = site(
            "b.example.org",
            vec![issue("error", Some("/"), "php_error", "x")],
        );
        named.report.site_name = "Customer B".to_owned();
        named.report.pages = None;
        let mail = render(&[site("a.example.org", many), named], &TOTALS).unwrap();

        assert_eq!(
            mail.subject,
            "nachtwache: 1 new error, 14 new warnings on 2 sites"
        );
        let body = mail.body;
        // A report from before the numbers were taken at closing has none.
        assert!(
            body.starts_with("Customer B (https://b.example.org)\n  New issues: 1 error\n"),
            "{body}"
        );
        assert!(body.contains("    warning  /9  noindex: noindex\n    … and 4 more\n"));
        assert!(!body.contains("/10 "), "{body}");
    }

    #[test]
    fn a_long_message_is_cut() {
        let text = short(&"x".repeat(500));
        assert_eq!(text.chars().count(), MAX_TEXT);
        assert!(text.ends_with('…'));
    }
}
