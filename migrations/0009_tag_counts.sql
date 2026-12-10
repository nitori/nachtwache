-- The page overview also says how many open issues are behind each tag: a
-- page with two broken links has the tag `broken_link` once, with a count of 2.
DROP VIEW page_overview;

CREATE VIEW page_overview AS
SELECT
    p.*,
    s.origin AS origin,
    sp.path AS source_path,
    (SELECT COUNT(*) FROM pages c WHERE c.source_page_id = p.id) AS children_count,
    (SELECT COUNT(*) FROM issues i
      WHERE i.page_id = p.id AND i.resolved_at IS NULL AND i.ignored = 1) AS ignored_issues,
    (SELECT json_group_array(t.kind) FROM (
        SELECT DISTINCT i.kind FROM issues i
         WHERE i.page_id = p.id AND i.resolved_at IS NULL AND i.ignored = 0
         ORDER BY i.kind
    ) AS t) AS tags,
    (SELECT json_group_object(t.kind, t.issues) FROM (
        SELECT i.kind, COUNT(*) AS issues FROM issues i
         WHERE i.page_id = p.id AND i.resolved_at IS NULL AND i.ignored = 0
         GROUP BY i.kind
    ) AS t) AS tag_counts,
    CASE
        WHEN p.attempt > 0 THEN 'retrying'
        WHEN p.next_scan_at <= unixepoch() THEN 'queued'
        ELSE 'done'
    END AS state
FROM pages p
JOIN sites s ON s.id = p.site_id
LEFT JOIN pages sp ON sp.id = p.source_page_id;
