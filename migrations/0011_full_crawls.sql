-- A site is crawled in full crawls: each one starts from the always-scan
-- pages and the sitemaps, follows the links and ends when every page it
-- reached has been scanned. Pages it did not reach are deleted at its end.
-- See docs/plan.md, section 3.
--
-- sites.crawl_seq         number of the current (or last) crawl; 0 = none yet
-- sites.crawl_started_at  when it started
-- sites.crawl_finished_at when it ended; NULL while it runs
-- sites.last_crawl_s      how long the last finished crawl took, in seconds
-- sites.last_crawl_pages  how many pages and files it left
-- pages.crawl_seq         the crawl that reached the page last
-- pages.next_scan_at      NULL for a page that waits for nothing: it is
--                         scanned again when the next crawl reaches it
--
-- Every site begins with a new crawl after this migration: nothing is due,
-- and the pages that are known stay until that crawl has ended.
DROP VIEW site_overview;
DROP VIEW page_overview;
DROP INDEX pages_due;

ALTER TABLE sites ADD COLUMN crawl_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sites ADD COLUMN crawl_started_at INTEGER;
ALTER TABLE sites ADD COLUMN crawl_finished_at INTEGER;
ALTER TABLE sites ADD COLUMN last_crawl_s INTEGER;
ALTER TABLE sites ADD COLUMN last_crawl_pages INTEGER;

ALTER TABLE pages ADD COLUMN crawl_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE pages DROP COLUMN next_scan_at;
ALTER TABLE pages ADD COLUMN next_scan_at INTEGER;
UPDATE pages SET attempt = 0;

CREATE INDEX pages_due ON pages (site_id, next_scan_at) WHERE next_scan_at IS NOT NULL;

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

-- States:
--   stopped   -> stopped through the API
--   throttled -> slowed down after 429s or server errors
--   crawling  -> a crawl is running, or pages wait for a scan that was asked for
--   idle      -> the last crawl has ended and the next has not begun
CREATE VIEW site_overview AS
SELECT
    o.*,
    CASE
        WHEN o.stopped = 1 THEN 'stopped'
        WHEN o.throttle_factor > 1
          OR (o.backoff_until IS NOT NULL AND o.backoff_until > unixepoch()) THEN 'throttled'
        WHEN o.crawl_running = 1 OR o.pages_due > 0 THEN 'crawling'
        ELSE 'idle'
    END AS state
FROM (
    SELECT
        s.*,
        -- A site that was never crawled is about to be.
        (s.crawl_finished_at IS NULL) AS crawl_running,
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
