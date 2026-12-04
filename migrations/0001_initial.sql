-- Initial schema. See docs/plan.md, section 5.
-- Timestamps are unix seconds.

CREATE TABLE sites (
    id                  INTEGER PRIMARY KEY,
    origin              TEXT NOT NULL UNIQUE,       -- https://www.example.org
    name                TEXT NOT NULL,
    expect_noindex      INTEGER NOT NULL DEFAULT 0,
    stopped             INTEGER NOT NULL DEFAULT 0,

    -- settings
    interval_min_s      INTEGER NOT NULL DEFAULT 30,
    interval_max_s      INTEGER NOT NULL DEFAULT 60,
    max_pages           INTEGER NOT NULL DEFAULT 5000,
    exclude_patterns    TEXT NOT NULL DEFAULT '[]', -- JSON array of regexes on path+query
    ignore_query_params TEXT NOT NULL DEFAULT '[]', -- JSON array, e.g. ["utm_*","fbclid"]
    error_patterns      TEXT NOT NULL DEFAULT '[]', -- JSON array of regexes
    disabled_checks     TEXT NOT NULL DEFAULT '[]', -- JSON array of checker ids
    notify_emails       TEXT NOT NULL DEFAULT '[]', -- JSON array

    -- crawl bookkeeping
    throttle_factor     INTEGER NOT NULL DEFAULT 1, -- 1 = normal pace, doubled on faults
    backoff_until       INTEGER,                    -- no requests before this time
    fault_streak        INTEGER NOT NULL DEFAULT 0,
    clean_streak        INTEGER NOT NULL DEFAULT 0,
    last_request_at     INTEGER,
    sitemap_checked_at  INTEGER,

    created_at          INTEGER NOT NULL,
    updated_at          INTEGER NOT NULL
);

CREATE TABLE pages (
    id               INTEGER PRIMARY KEY,
    site_id          INTEGER NOT NULL REFERENCES sites(id) ON DELETE CASCADE,
    path             TEXT NOT NULL,                 -- path + query, e.g. /produkte/?page=2

    -- where it was found
    source_kind      TEXT NOT NULL,                 -- seed | link | redirect | sitemap
    source_page_id   INTEGER REFERENCES pages(id) ON DELETE CASCADE,
    source_url       TEXT,                          -- sitemap URL for source_kind = sitemap
    always_scan      INTEGER NOT NULL DEFAULT 0,
    in_sitemap       INTEGER NOT NULL DEFAULT 0,
    discovered_at    INTEGER NOT NULL,

    -- scheduling
    next_scan_at     INTEGER NOT NULL,              -- due when <= now
    attempt          INTEGER NOT NULL DEFAULT 0,    -- > 0 while retrying
    last_scanned_at  INTEGER,
    scan_count       INTEGER NOT NULL DEFAULT 0,
    not_found_streak INTEGER NOT NULL DEFAULT 0,

    -- result of the last scan
    status           INTEGER,                       -- HTTP status, NULL if the fetch failed
    fetch_error      TEXT,                          -- e.g. "timeout", "dns"
    content_type     TEXT,
    redirect_to      TEXT,                          -- absolute URL
    response_ms      INTEGER,
    title            TEXT,
    indexable        INTEGER,                       -- NULL for non-HTML

    -- issue summary, kept in sync by the issue code
    open_errors      INTEGER NOT NULL DEFAULT 0,
    open_warnings    INTEGER NOT NULL DEFAULT 0,
    had_issues       INTEGER NOT NULL DEFAULT 0,

    UNIQUE (site_id, path)
);
CREATE INDEX pages_due    ON pages (site_id, next_scan_at);
CREATE INDEX pages_source ON pages (source_page_id);

CREATE TABLE issues (
    id              INTEGER PRIMARY KEY,
    site_id         INTEGER NOT NULL REFERENCES sites(id) ON DELETE CASCADE,
    page_id         INTEGER REFERENCES pages(id) ON DELETE CASCADE, -- NULL = site-level
    kind            TEXT NOT NULL,                  -- not_found, noindex, typo3_oops, ...
    severity        TEXT NOT NULL,                  -- error | warning | info
    fingerprint     TEXT NOT NULL DEFAULT '',       -- tells apart several issues of one kind
                                                    -- on one page (broken_link: target path)
    message         TEXT NOT NULL,
    details         TEXT NOT NULL DEFAULT '{}',     -- JSON
    related_page_id INTEGER REFERENCES pages(id) ON DELETE CASCADE, -- broken_link: the target
    first_seen_at   INTEGER NOT NULL,
    last_seen_at    INTEGER NOT NULL,
    resolved_at     INTEGER,                        -- NULL = open
    ignored         INTEGER NOT NULL DEFAULT 0,     -- matched by an ignore rule
    notified_at     INTEGER
);
CREATE UNIQUE INDEX issues_open ON issues (site_id, ifnull(page_id, 0), kind, fingerprint)
    WHERE resolved_at IS NULL;
CREATE INDEX issues_page ON issues (page_id, resolved_at);
CREATE INDEX issues_kind ON issues (site_id, kind) WHERE resolved_at IS NULL;

CREATE TABLE ignore_rules (
    id           INTEGER PRIMARY KEY,
    site_id      INTEGER NOT NULL REFERENCES sites(id) ON DELETE CASCADE,
    kind         TEXT NOT NULL,
    path         TEXT,                              -- exact page path, or
    path_pattern TEXT,                              -- regex on the page path (one of the two is set)
    fingerprint  TEXT,                              -- NULL = any
    note         TEXT NOT NULL DEFAULT '',
    created_at   INTEGER NOT NULL
);
CREATE INDEX ignore_rules_site ON ignore_rules (site_id, kind);

-- A site with its derived state and counters. States are never stored:
--   stopped   -> stopped through the API
--   throttled -> slowed down after faults, or waiting out a backoff
--   crawling  -> at least one page is due
--   idle      -> nothing is due
CREATE VIEW site_overview AS
SELECT
    o.*,
    CASE
        WHEN o.stopped = 1 THEN 'stopped'
        WHEN o.throttle_factor > 1
          OR (o.backoff_until IS NOT NULL AND o.backoff_until > unixepoch()) THEN 'throttled'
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
