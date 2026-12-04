//! Ignore rules: issues of one kind that are intended on one page, or on all
//! pages whose path matches a pattern. See `docs/plan.md`, section 4.

use regex::Regex;

use super::kind;
use crate::db::ignore_rules::IgnoreRuleRow;
use crate::site::FieldErrors;

#[derive(Debug, Clone)]
enum PathMatch {
    Exact(String),
    Pattern(Regex),
}

#[derive(Debug, Clone)]
struct Rule {
    id: i64,
    kind: String,
    path: PathMatch,
    /// `None` matches every fingerprint.
    fingerprint: Option<String>,
}

/// The ignore rules of one site, ready for matching.
#[derive(Debug, Clone, Default)]
pub struct RuleSet {
    rules: Vec<Rule>,
}

impl RuleSet {
    pub fn new(rows: &[IgnoreRuleRow]) -> Self {
        let rules = rows
            .iter()
            .filter_map(|row| {
                let path = match (&row.path, &row.path_pattern) {
                    (Some(path), _) => PathMatch::Exact(path.clone()),
                    // Patterns are checked when a rule is created.
                    (None, Some(pattern)) => PathMatch::Pattern(Regex::new(pattern).ok()?),
                    (None, None) => return None,
                };
                Some(Rule {
                    id: row.id,
                    kind: row.kind.clone(),
                    path,
                    fingerprint: row.fingerprint.clone(),
                })
            })
            .collect();
        Self { rules }
    }

    /// The id of the first rule that silences an issue of `kind` with this
    /// fingerprint on the page at `path`.
    pub fn matching(&self, kind: &str, path: &str, fingerprint: &str) -> Option<i64> {
        self.rules
            .iter()
            .find(|rule| {
                rule.kind == kind
                    && rule.fingerprint.as_deref().is_none_or(|f| f == fingerprint)
                    && match &rule.path {
                        PathMatch::Exact(exact) => exact == path,
                        PathMatch::Pattern(pattern) => pattern.is_match(path),
                    }
            })
            .map(|rule| rule.id)
    }
}

/// Checks the fields of a new rule: a known kind and exactly one of a path
/// and a path pattern.
pub fn validate(
    kind: &str,
    path: Option<&str>,
    path_pattern: Option<&str>,
    errors: &mut FieldErrors,
) {
    if kind::page_kind(kind).is_none() {
        errors.insert("kind".into(), "is not a kind of page issue".into());
    }
    match (path, path_pattern) {
        (Some(_), Some(_)) => {
            errors.insert(
                "path_pattern".into(),
                "give either `path` or `path_pattern`, not both".into(),
            );
        }
        (None, None) => {
            errors.insert(
                "path".into(),
                "one of `path` and `path_pattern` is required".into(),
            );
        }
        (Some(path), None) => {
            if !path.starts_with('/') {
                errors.insert("path".into(), "must be a path starting with `/`".into());
            }
        }
        (None, Some(pattern)) => {
            if let Err(err) = Regex::new(pattern) {
                errors.insert(
                    "path_pattern".into(),
                    format!("is not a valid regular expression: {err}"),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(
        id: i64,
        kind: &str,
        path: Option<&str>,
        pattern: Option<&str>,
        fingerprint: Option<&str>,
    ) -> IgnoreRuleRow {
        IgnoreRuleRow {
            id,
            site_id: 1,
            kind: kind.to_owned(),
            path: path.map(str::to_owned),
            path_pattern: pattern.map(str::to_owned),
            fingerprint: fingerprint.map(str::to_owned),
            note: String::new(),
            created_at: 0,
        }
    }

    #[test]
    fn a_rule_for_one_page_matches_only_that_path_and_kind() {
        let rules = RuleSet::new(&[row(1, "noindex", Some("/impressum/"), None, None)]);
        assert_eq!(rules.matching("noindex", "/impressum/", ""), Some(1));
        assert_eq!(rules.matching("noindex", "/impressum/team/", ""), None);
        assert_eq!(rules.matching("not_found", "/impressum/", ""), None);
    }

    #[test]
    fn a_pattern_rule_matches_all_paths_it_fits() {
        let rules = RuleSet::new(&[row(
            2,
            "link_not_canonical",
            None,
            Some("^/kategorie/"),
            None,
        )]);
        assert_eq!(
            rules.matching("link_not_canonical", "/kategorie/a/", "/artikel-1/"),
            Some(2)
        );
        assert_eq!(rules.matching("link_not_canonical", "/blog/", "/x/"), None);
    }

    #[test]
    fn a_fingerprint_narrows_a_rule_to_one_occurrence() {
        let rules = RuleSet::new(&[row(3, "broken_link", Some("/"), None, Some("/alt/"))]);
        assert_eq!(rules.matching("broken_link", "/", "/alt/"), Some(3));
        assert_eq!(rules.matching("broken_link", "/", "/anders/"), None);
    }

    #[test]
    fn new_rules_are_validated() {
        let check = |kind, path, pattern| {
            let mut errors = FieldErrors::new();
            validate(kind, path, pattern, &mut errors);
            errors.into_keys().collect::<Vec<_>>()
        };
        assert!(check("noindex", Some("/a/"), None).is_empty());
        assert!(check("noindex", None, Some("^/a/")).is_empty());
        assert_eq!(check("ok", Some("/a/"), None), ["kind"]);
        assert_eq!(check("site_unreachable", Some("/a/"), None), ["kind"]);
        assert_eq!(check("noindex", None, None), ["path"]);
        assert_eq!(check("noindex", Some("a"), None), ["path"]);
        assert_eq!(check("noindex", Some("/a/"), Some("x")), ["path_pattern"]);
        assert_eq!(check("noindex", None, Some("(")), ["path_pattern"]);
    }
}
