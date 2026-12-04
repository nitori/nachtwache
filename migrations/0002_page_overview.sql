-- A page with what the API shows next to its own columns: where it was found,
-- its tags and its derived state. See docs/plan.md, sections 2 and 3.
--
-- Tags are the kinds of the page's open, non-ignored issues.
-- States (the fourth, `fetching`, is only known to the running crawler):
--   retrying -> hit a temporary fault, waiting for the next attempt
--   queued   -> due for a scan
--   done     -> scanned, not due yet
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
    CASE
        WHEN p.attempt > 0 THEN 'retrying'
        WHEN p.next_scan_at <= unixepoch() THEN 'queued'
        ELSE 'done'
    END AS state
FROM pages p
JOIN sites s ON s.id = p.site_id
LEFT JOIN pages sp ON sp.id = p.source_page_id;
