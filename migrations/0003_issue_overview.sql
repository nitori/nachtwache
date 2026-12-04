-- The rule that silences an ignored issue. `ignored` stays the flag the
-- counters and views use; this says which rule set it.
ALTER TABLE issues ADD COLUMN ignore_rule_id INTEGER REFERENCES ignore_rules(id) ON DELETE SET NULL;

-- Link issues are found when the link's target is scanned.
CREATE INDEX issues_related ON issues (related_page_id) WHERE resolved_at IS NULL;

-- An issue with what the API shows next to its own columns.
CREATE VIEW issue_overview AS
SELECT
    i.*,
    s.origin AS origin,
    p.path AS page_path
FROM issues i
JOIN sites s ON s.id = i.site_id
LEFT JOIN pages p ON p.id = i.page_id;

-- An ignore rule with the number of open issues it silences.
CREATE VIEW ignore_rule_overview AS
SELECT
    r.*,
    (SELECT COUNT(*) FROM issues i
      WHERE i.ignore_rule_id = r.id AND i.resolved_at IS NULL) AS matching_issues
FROM ignore_rules r;
