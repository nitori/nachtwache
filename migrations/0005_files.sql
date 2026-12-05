-- Linked files (PDFs, images, downloads) are kept as pages, because a link to
-- one can break. They are not pages to look at, though: the lists leave them
-- out, and the site only says how many there are (`pages_files`).
--
-- A file is a page that answered 2xx with something that is not HTML and has
-- no open error or warning. The same rule is `IS_FILE` in src/db/pages.rs.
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
