-- One crawl rate per site, in pages per minute, replaces the two pairs of
-- interval bounds (a fast pace for new pages, a slow one for rescans).
-- Every site starts at the default rate of 10.
--
-- The view reads `s.*`, so it is dropped while the columns change and comes
-- back unchanged.
DROP VIEW site_overview;

ALTER TABLE sites ADD COLUMN pages_per_minute INTEGER NOT NULL DEFAULT 10;
ALTER TABLE sites DROP COLUMN interval_min_s;
ALTER TABLE sites DROP COLUMN interval_max_s;
ALTER TABLE sites DROP COLUMN discover_interval_min_s;
ALTER TABLE sites DROP COLUMN discover_interval_max_s;

CREATE VIEW site_overview AS
SELECT
    o.*,
    CASE
        WHEN o.stopped = 1 THEN 'stopped'
        WHEN o.throttle_factor > 1
          OR (o.backoff_until IS NOT NULL AND o.backoff_until > unixepoch()) THEN 'throttled'
        WHEN o.pages_new > 0 THEN 'discovering'
        WHEN o.pages_due > 0 THEN 'crawling'
        ELSE 'idle'
    END AS state
FROM (
    SELECT
        s.*,
        (SELECT COUNT(*) FROM pages p WHERE p.site_id = s.id) AS pages_total,
        (SELECT COUNT(*) FROM pages p
          WHERE p.site_id = s.id
            AND COALESCE(p.status, 0) BETWEEN 200 AND 299
            AND lower(COALESCE(p.content_type, '')) NOT LIKE 'text/html%'
            AND lower(COALESCE(p.content_type, '')) NOT LIKE 'application/xhtml+xml%'
            AND p.open_errors = 0 AND p.open_warnings = 0) AS pages_files,
        (SELECT COUNT(*) FROM pages p
          WHERE p.site_id = s.id AND p.next_scan_at <= unixepoch()) AS pages_due,
        (SELECT COUNT(*) FROM pages p
          WHERE p.site_id = s.id AND p.next_scan_at <= unixepoch() AND p.attempt = 0) AS pages_queued,
        (SELECT COUNT(*) FROM pages p
          WHERE p.site_id = s.id AND p.next_scan_at <= unixepoch()
            AND p.last_scanned_at IS NULL) AS pages_new,
        (SELECT COUNT(*) FROM pages p
          WHERE p.site_id = s.id AND p.attempt > 0) AS pages_retrying,
        (SELECT MAX(p.last_scanned_at) FROM pages p WHERE p.site_id = s.id) AS last_scan_at,
        (SELECT MIN(p.next_scan_at) FROM pages p
          WHERE p.site_id = s.id AND p.next_scan_at > unixepoch()) AS next_due_at,
        (SELECT COUNT(*) FROM issues i
          WHERE i.site_id = s.id AND i.resolved_at IS NULL AND i.ignored = 0
            AND i.severity = 'error') AS open_errors,
        (SELECT COUNT(*) FROM issues i
          WHERE i.site_id = s.id AND i.resolved_at IS NULL AND i.ignored = 0
            AND i.severity = 'warning') AS open_warnings,
        (SELECT COUNT(*) FROM pages p
          WHERE p.site_id = s.id AND (p.open_errors > 0 OR p.open_warnings > 0)) AS pages_with_issues
    FROM sites s
) AS o;
