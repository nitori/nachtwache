-- Two paces per site: a fast one while it has pages that were never scanned,
-- and the existing one (interval_min_s, interval_max_s) for rescans.
ALTER TABLE sites ADD COLUMN discover_interval_min_s INTEGER NOT NULL DEFAULT 1;
ALTER TABLE sites ADD COLUMN discover_interval_max_s INTEGER NOT NULL DEFAULT 5;

-- The view names its columns when it is created, so it has to be made again
-- to see the new ones. New: `pages_new` and the state `discovering`.
--   stopped     -> stopped through the API
--   throttled   -> slowed down after faults, or waiting out a backoff
--   discovering -> pages that were never scanned are waiting: the fast pace
--   crawling    -> at least one page is due
--   idle        -> nothing is due
DROP VIEW site_overview;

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
          WHERE p.site_id = s.id AND p.next_scan_at <= unixepoch()) AS pages_due,
        (SELECT COUNT(*) FROM pages p
          WHERE p.site_id = s.id AND p.next_scan_at <= unixepoch() AND p.attempt = 0) AS pages_queued,
        -- Due and never scanned. A page that waits for a retry of its first
        -- scan is not counted until that retry is due.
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
