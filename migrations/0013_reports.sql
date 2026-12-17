-- Reports: what changed for the worse on a site, collected while it is
-- crawled and sent as one email a day for all sites. See docs/plan.md,
-- section "Reports".
--
-- A site has one report that is collecting (closed_at IS NULL). It is made
-- by the first thing there is to note and closed when the daily email is put
-- together; what happens after that goes into the next one.
CREATE TABLE reports (
    id                INTEGER PRIMARY KEY,
    site_id           INTEGER NOT NULL REFERENCES sites(id) ON DELETE CASCADE,
    created_at        INTEGER NOT NULL,
    -- The numbers at the end of the last crawl that ended while the report
    -- was collecting. NULL = none ended.
    crawl_finished_at INTEGER,
    pages             INTEGER,
    errors            INTEGER,             -- open and not ignored, site-level issues included
    warnings          INTEGER,
    closed_at         INTEGER              -- NULL = the one that is collecting
);
CREATE UNIQUE INDEX reports_open ON reports (site_id) WHERE closed_at IS NULL;
CREATE INDEX reports_closed ON reports (closed_at, site_id);

CREATE TABLE report_entries (
    id          INTEGER PRIMARY KEY,
    report_id   INTEGER NOT NULL REFERENCES reports(id) ON DELETE CASCADE,
    kind        TEXT NOT NULL,             -- issue_opened | page_gone | dns_changed
    path        TEXT,                      -- the page; NULL = the site as a whole
    -- issue_opened only. No foreign key: the entry stays when the issue is
    -- deleted with its page.
    issue_id    INTEGER,
    issue_kind  TEXT,
    severity    TEXT,                      -- error | warning
    message     TEXT NOT NULL,             -- the issue's message, the page's title, the DNS change
    at          INTEGER NOT NULL
);
CREATE INDEX report_entries_report ON report_entries (report_id);
