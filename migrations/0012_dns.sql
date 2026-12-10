-- DNS tracking: the records of a site's host and of its registrable domain
-- are looked up about once a day. `dns_records` holds what the last lookup
-- found, `dns_changes` every change since the first one. See docs/plan.md,
-- section "DNS tracking".
-- sites.dns_check_at: when the records are looked up next; NULL = as soon
-- as possible.
ALTER TABLE sites ADD COLUMN dns_check_at INTEGER;

CREATE TABLE dns_records (
    id            INTEGER PRIMARY KEY,
    site_id       INTEGER NOT NULL REFERENCES sites(id) ON DELETE CASCADE,
    name          TEXT NOT NULL,               -- www.example.org, example.org, _dmarc.example.org
    record_type   TEXT NOT NULL,               -- A, AAAA, CNAME, MX, NS, TXT
    rdata         TEXT NOT NULL DEFAULT '[]',  -- JSON array of the values, sorted; [] = no such record
    first_seen_at INTEGER NOT NULL,
    checked_at    INTEGER NOT NULL,            -- the last lookup that got an answer
    changed_at    INTEGER,                     -- NULL = unchanged since the first lookup
    UNIQUE (site_id, name, record_type)
);

CREATE TABLE dns_changes (
    id            INTEGER PRIMARY KEY,
    site_id       INTEGER NOT NULL REFERENCES sites(id) ON DELETE CASCADE,
    name          TEXT NOT NULL,
    record_type   TEXT NOT NULL,
    old_rdata     TEXT NOT NULL,               -- JSON arrays, as in dns_records.rdata
    new_rdata     TEXT NOT NULL,
    changed_at    INTEGER NOT NULL
);
CREATE INDEX dns_changes_site ON dns_changes (site_id, changed_at);
