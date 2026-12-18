# nachtwache — Project Plan

Status: draft, nothing implemented yet. The endpoint reference is in [api.md](api.md).

## 1. What it is

nachtwache crawls websites from front to end, again and again (a full crawl
about once a day), runs each response through a set of checkers, and exposes the results
(pages, issues, states) through a JSON API for an existing dashboard.

| Topic      | Decision                                                              |
|------------|-----------------------------------------------------------------------|
| Scale      | ~30–50 sites, up to ~100. Mostly TYPO3 and WordPress.                 |
| Fetching   | Plain HTTP with `reqwest`. No JavaScript rendering.                   |
| Deployment | One self-hosted binary: crawler and API in one process, one SQLite file in `var/`. |
| Pace       | Per site: a number of pages per minute, 10 by default. Sites are crawled side by side. |
| Output     | JSON API. Optional daily report by email (§11).                       |

Not in scope: uptime monitoring (a separate Uptime Kuma instance does that).
Not in the first version: checking external links, checking assets (images,
CSS, JS), TLS checks. DNS records are tracked for changes (§10), not checked.

## 2. Concepts

### Site
The root of everything. A site is bound to an **origin** (scheme + host + port,
as browsers define it). Any URL given on creation is reduced to its origin, and
a missing scheme means `https://`. Only URLs of that origin are crawled.

Per-site settings:
- `expect_noindex`: for development and staging sites. `noindex` pages are then
  normal, and a page that is *indexable* is reported instead.
- `always_scan`: the paths every crawl starts from. They are never scrapped.
  Contains `/` on creation.
- `exclude_patterns`, `ignore_query_params`, `max_pages`: keep the crawl out of
  endless URL spaces (calendars, search, faceted filters).
- `pagination_selectors`: CSS selectors of pagination wrappers, so that only
  the first pages of a paginated list are crawled (see "Paginated lists").
- `canonical_ignore_params`: query parameters that are left out when a link is
  compared with the canonical URL of its target (see `link_not_canonical`).
- `error_patterns`: extra text patterns to report, for sites with a custom error message.
- `disabled_checks`: checker ids to switch off for this site.

### Page
One URL of the site, stored as path + query (the origin is on the site).
Fragments are dropped. A page remembers **where it was found**:

| `source_kind` | Meaning                                              |
|---------------|------------------------------------------------------|
| `seed`        | From the `always_scan` list. Never scrapped.         |
| `link`        | Found as a link on `source_page_id`.                 |
| `pagination`  | Found on `source_page_id`, but only inside a pagination: another page of the same list. |
| `redirect`    | `source_page_id` redirected to it.                   |
| `sitemap`     | Listed in a sitemap (and not found another way first). |

The source is set by whoever reaches the page first in a crawl. A later
sighting on another page in the same crawl does not change it. The next crawl
sets it again, usually to the same page; it changes when that page no longer
links here and another one does.

### Issue
Something a checker found on a page (or on the site as a whole). An issue has a
`kind` (`not_found`, `noindex`, `typo3_oops`, …) and a `severity`
(`error`, `warning`, `info`). It stays open as long as scans keep finding it and
is resolved by the first scan that doesn't.

### Tag
The tags of a page are simply the kinds of its open issues. A scanned page with
no open `error` or `warning` issue has the tag `ok`. A page that was never
scanned, or that waits for another attempt after a temporary fault, is not
`ok`: nothing is known about it yet. `info` issues (e.g. `redirect`)
are tags without being problems. The dashboard filters and groups pages by tag.

## 3. Crawling

### Discovery
1. A new site starts with its `always_scan` pages (just `/`).
2. At the start of every crawl the site's `robots.txt` is read for `Sitemap:` lines, and
   `/sitemap.xml` is tried as a fallback. Sitemap indexes and `.xml.gz` are
   followed. Listed URLs of the site's origin are added as pages. The sitemap
   only helps find pages faster; the crawl works without one.
   - This happens right before the first page scan of the crawl, so a
     page that is listed has the sitemap as its source, also if pages link
     to it.
   - Only sitemaps on the site's own origin are read, at most 50 files.
   - The site's URL rules (`exclude_patterns`, `ignore_query_params`,
     `max_pages`) apply to the listed URLs as they do to links.
   - A sitemap index usually names one sitemap of the site's pages and
     further ones of records (news, jobs, events, …), often thousands that
     all come from one template. The sitemap of the pages is read in full: it
     is the one named `pages` (`?sitemap=pages` or a path segment `pages`).
     Of every other sitemap in an index, only a sample of 10 entries becomes
     pages. A sitemap that no index names is read in full.
   - The sample is picked by a hash of the week and each path. It looks
     random, but for a week the same sitemap gives the same sample, so the
     crawls of a week don't drop and add pages; a sitemap that changes a little
     changes the sample a little. Each week picks other records, so over time
     more of them are looked at. The price: last week's sampled pages are
     scrapped with their issues, unless something links to them.
   - Records that are not sampled are still crawled when a page links to them.
   - Every listed page gets `in_sitemap`, however it was found.
   - Sitemaps are read with a simple pattern for `<loc>` instead of an XML
     parser. The format is rigid, and this forgives small mistakes in a file.
3. Every scanned HTML page is searched for `<a href>` links. Same-origin
   targets that aren't known yet become pages with this page as their source.
4. A redirect is not followed automatically. The redirecting page is stored
   with its target, and a same-origin target becomes a page of its own with
   source kind `redirect`. Chains and loops then show up as plain data.
5. Non-HTML targets (PDFs and the like) are requested, their status is
   recorded, and the body is not downloaded.

### Paginated lists
A list with a pagination (news, publications, search results) would be
crawled page by page to its end, and each of its pages drags its entries
along. The first pages are enough to see that the list works.

- A link is a **pagination link** if it sits inside an element that one of
  the site's `pagination_selectors` matches (or is such an element). A path
  that the page also links outside a pagination is an ordinary link.
- A page follows only the first 2 pagination links, in the order of the
  document: from the first page of a list that is the second and the third.
  The rest are not stored.
- The pages found this way get source kind `pagination`, and such a page
  follows no pagination links at all. Its ordinary links (the entries it
  lists) are followed as always. So at most three pages of a list are crawled.
- A site starts with the selectors of the usual paginations (`.pagination`,
  and what common list and search plugins render).
- What is not found: entries that are only on a later page of a list. They
  are usually in the sitemap, and they come from the same template as the
  entries that are checked.
- Two separate paginations on one page share the limit of 2.

For a site that was crawled before the selectors were set, the next crawl no
longer reaches the later pages of a list, and they are scrapped at its end
with what was only found through them.

### Full crawls
A site is crawled in full crawls, one after the other. The list of pages is
not the plan of a crawl but its result: a crawl finds the site's pages anew
and compares what it finds with what is known.

1. A crawl begins with the `always_scan` pages and what the sitemaps list.
   Only those are due. Every other known page waits until the crawl reaches
   it.
2. Every scanned page leads to more: its links, or the target of its
   redirect. Each is compared at once with what is known:
   - a path that is new becomes a page, due at once;
   - a known page that this crawl has not reached yet is reached now: it is
     due, and the page that led to it becomes its source;
   - a page that this crawl has reached already is left alone.
3. The crawl ends when every page it reached has a final answer, however
   long that takes. A page that waits for a retry (below) keeps it open.
4. At its end, the pages it did not reach are scrapped, and the time it took
   is stored on the site with the number of pages it left
   (`last_crawl_s`, `last_crawl_pages`).
5. The next crawl begins `rescan_after_h` (24) hours after this one began, or
   at once if this one took longer. A site `rescan` begins one right away,
   also in the middle of a running crawl.

A page keeps its record from crawl to crawl as long as it is reached: its id,
its issues with their first-seen times, its history of having had issues. So
"new" keeps meaning new.

### Scrapping pages
The page list should only hold URLs that are still reachable through the site.

- Scrapping happens at the end of a crawl and not before: a page that one
  page no longer links to may still be reached through another one later in
  the same crawl.
- A page that could not say what it links to keeps what it led to before:
  after a failed scan (5xx, timeout, temporary page, a 3xx without a usable
  target), the pages that were found through it are taken into the crawl
  and scanned. The same goes for the pages that were only known from a
  sitemap, if `robots.txt` or a sitemap file could not be fetched.
- A page that returns 404/410 keeps them once. On the second crawl in a row
  they are no longer taken along and go, unless something else reaches them.
- Scrapping a page also scraps the pages whose source it is, which are the
  ones that were not reached either. `always_scan` pages are never scrapped.
- A page is scanned outside of a crawl when the API asks for it (page
  `rescan`). What it leads to is compared in the same way; what it led to
  before in the same crawl and no longer does is scrapped at once.
- A site's `max_pages` counts the pages a crawl has reached. What is found
  beyond it is not taken in.

Scrapped pages and their issues are deleted, not archived.

### Scheduling
There is no daily batch and no schedule per page. Each site has its own worker
that repeats:

1. Wait until the site's rate allows the next request, see "Rate" below.
2. Begin the next crawl if it is due, and read the sitemaps.
3. Take the page that is due (`next_scan_at <= now`) with the highest priority.
4. Fetch it, check it, store the result. The page then waits for nothing
   (`next_scan_at` is `NULL`) until a crawl reaches it again.
5. If nothing is due: end the crawl if nothing waits for a retry either. The
   site is `idle` until the next crawl begins.

**Rate.** A site has one setting for its pace: `pages_per_minute`, 10 by
default, between 1 and 600. It is the only pacing there is: new pages and
rescans are requested at the same rate.

- The rate counts from the start of one request to the start of the next
  (6 s apart at 10 per minute), so a slow server does not lower it. A site
  still sends one request at a time: if an answer takes longer than the gap,
  the next request follows it directly.
- Each gap is up to 20 % shorter or longer than the even one, so the requests
  don't arrive like clockwork. Over a minute it evens out.
- A changed rate applies at once, also to the request that is waiting.

At 10 pages per minute a crawl of a site of 1 600 pages takes under three
hours. A site with more than 14 400 pages does not finish within a day at that
rate; its crawls then follow each other without a pause.

**Priority** among the pages that are due. A crawl scans all of them; the
order decides how soon a problem is seen:

0. a page whose rescan was asked for through the API
1. `always_scan` pages
2. pages with open issues, and pages being retried
3. pages never scanned
4. pages that had issues in the past
5. everything else, longest-waiting first

After a restart a worker waits out the gap since the site's last request, so
restarts never cause a burst.

The API wakes the crawler whenever sites or pages change (create, delete,
start, stop, rescan), so changes take effect at once. Stopping a site aborts its request in
flight.

**Across sites**: all site workers run at the same time. Pacing is per site
and nothing else: each site sends one request at a time at its own rate and
slows down by itself on faults (below). There is no limit per server or IP
address; sites that share a server are each crawled at their own rate. The
one thing that applies across sites is a cap on the requests in flight at the
same time (`max_concurrent_requests`), which bounds what the crawler itself
uses and is not a pacing tool.

### Temporary faults and throttling

| Response                                         | Page                                   | Site                          |
|--------------------------------------------------|----------------------------------------|-------------------------------|
| 429                                              | retry after `Retry-After` (max 1 h)    | rate halved                   |
| 5xx, 408, timeout, connection or TLS error       | retry after 5 min, 30 min, 2 h         | rate halved after 3 in a row  |
| TYPO3 "Page is being generated" (see §4)         | retry after 60 s                       | —                             |
| WordPress maintenance page (see §4)              | retry after 5 min                      | —                             |
| 4xx other than 408/429                           | final result, issue opened             | —                             |

- After the last retry fails, the fault becomes a normal issue (`http_5xx`,
  `fetch_failed`) and the scan counts as done. Until then the crawl stays
  open: the retries of one page can add up to 2.5 hours to its duration.
- The rate is halved down to a sixteenth, and never below one request in
  10 min. It doubles again after 10 clean responses. While it is below the
  site's setting the state is `throttled`.
- If the `always_scan` pages can't be reached at all, a site-level
  `site_unreachable` issue is opened.

### States
States are derived from the stored columns instead of being written on every
step, so a crash can't leave anything stuck in "fetching".

Site:

| State       | Meaning                                                        |
|-------------|----------------------------------------------------------------|
| `crawling`  | A crawl is running, or pages wait for a scan that was asked for. |
| `idle`      | The last crawl has ended. `next_crawl_at` says when the next begins. |
| `throttled` | Crawling at a reduced rate after 429s or server errors.        |
| `stopped`   | Stopped through the API. Stays stopped until started again.    |

Page:

| State      | Meaning                                            |
|------------|----------------------------------------------------|
| `queued`   | Due for a scan: the running crawl has reached it.  |
| `fetching` | Request in flight.                                 |
| `retrying` | Hit a temporary fault, waiting for the next attempt. |
| `done`     | Scanned. Also a known page the running crawl has not reached yet. |

## 4. Checkers

The pipeline for one page:

```
fetch ──▶ PageContext ──▶ parse HTML once ──▶ checkers (in order) ──▶ findings
                                         └──▶ link extraction ──▶ new pages / scrapping
```

`PageContext` holds the URL, the response (or why there was none), the parsed
document (if HTML) and the site settings. A checker is a plain function that
gets a reference to it and adds zero or more findings; `checks::run` calls them
in order:

```rust
type Checker = fn(&PageContext<'_>, &mut Vec<Finding>);
```

A finding has a kind, a severity, a message, kind-specific details and a
fingerprint that tells apart several findings of one kind on one page. The
site's `disabled_checks` lists kinds; findings of those kinds are dropped.

Parsing and all checkers run together in one `spawn_blocking` call. Running
checkers in parallel isn't worth it: each takes microseconds on a parsed page,
and the crawl does one page per site every 30 s.

Checkers only run on a final answer. While a page is being retried, its issues
stay as they are.

After the checkers have run, the findings are compared with the page's open
issues: new ones are opened, known ones get a fresh `last_seen_at`, and open
issues that weren't found again are resolved. A problem that comes back later
opens a new issue. The same happens, separately, for the findings about the
link that leads to the page; those issues sit on the source page and point to
the scanned page (`related_page_id`).

### First set

| Kind                 | Severity | Detects                                                                 |
|----------------------|----------|-------------------------------------------------------------------------|
| `not_found`          | error    | 404 or 410                                                              |
| `http_4xx`           | error    | other 4xx (401/403 as warning)                                          |
| `http_5xx`           | error    | 5xx that survived the retries                                           |
| `fetch_failed`       | error    | DNS, connection, TLS or timeout failure that survived the retries       |
| `broken_link`        | error    | set on the **source page** of a page that returns 4xx or 5xx (not 401/403), naming the target |
| `link_to_redirect`   | warning  | set on the **source page** when the URL it links to redirects (e.g. a link without the trailing slash), naming the link and the target |
| `link_not_canonical` | warning  | set on the **source page** when the URL it links to has a same-origin canonical that differs from the link, naming both |
| `redirect`           | info     | page redirects (target in the details)                                  |
| `redirect_external`  | info     | page redirects to another origin                                        |
| `noindex`            | warning  | `noindex` in meta robots or `X-Robots-Tag` (not reported with `expect_noindex`) |
| `indexable`          | warning  | page is indexable although the site has `expect_noindex`                |
| `canonical_external` | warning  | canonical points to another origin (staging URL leaking into production) |
| `typo3_oops`         | error    | "Oops, an error occurred!" anywhere in the page                         |
| `typo3_t3_link`      | error    | `href`/`src` starting with `t3://` (link output without RTE processing) |
| `typo3_exception`    | error    | TYPO3 debug exception page ("Uncaught TYPO3 Exception")                 |
| `php_error`          | error    | PHP error output: `<b>Fatal error</b>:`, `<b>Warning</b>:`, `<b>Notice</b>:`, `<b>Deprecated</b>:`, `Parse error`, Xdebug tables |
| `wp_critical_error`  | error    | "There has been a critical error on this website." (and the German text) |
| `wp_db_error`        | error    | "Error establishing a database connection", "WordPress database error" (and the German texts) |
| `custom_pattern`     | error    | a match of the site's `error_patterns` (one issue per pattern)          |
| `empty_page`         | warning  | 2xx HTML page whose body has no text and no media (images, iframes, form controls, …) |
| `page_too_large`     | warning  | the HTML is larger than `max_body_bytes` (5 MB); the rest was cut off, so it was neither checked nor searched for links |
| `not_html`           | info     | non-HTML target (a PDF, an image, a download). Decided by the `Content-Type` of the answer, never by the file ending; the body is not downloaded. Such a file stays a `pages` row, so a link to it can break, but the lists leave it out and the site only counts it (`crawl.files`) |

The text checks (`typo3_*`, `php_error`, `wp_*`, `custom_pattern`) look at every
HTML answer, whatever its status, so a 500 page that shows an "Oops" carries
both `http_5xx` and `typo3_oops`. `noindex`, `indexable`, `canonical_external`
and `empty_page` only judge 2xx answers. `indexable` is only reported for HTML
pages, so that a staging site doesn't get one issue per PDF.

Notes on the two link checks:
- Like `broken_link`, they are found when the *target* is scanned and are set
  on its one source page. They go away when the source drops or corrects the
  link (the old target is then scrapped).
- URLs are compared after normalization, so a fragment or an ignored query
  parameter is not a difference. A trailing slash is.
- If the source is a sitemap, the issue is site-level ("sitemap lists a
  redirecting / non-canonical URL"). `seed` pages have no source and get neither.
- If the source *redirects* to the page instead of linking to it, only
  `broken_link` applies ("Redirects to …, which returns 404"). A chain of
  redirects is visible on the redirecting pages themselves.
- The fingerprint of these issues is the target's path, so one of several
  broken links on a page can be ignored on its own.
- A canonical to another origin is `canonical_external` only, not both.
- Several pages sharing one canonical is **not** checked.
- For `link_not_canonical`, the site's `canonical_ignore_params` are left out
  on both sides of the comparison: a link with a tracking or campaign
  parameter (`?utm_source=…`, a donation widget's target) is not a wrong link.
  The link is still followed and stored as written; this is the difference to
  `ignore_query_params`, which removes parameters from the URLs themselves.
  - How a parameter is written: `name` is that
    parameter, `^name` every parameter starting with it, `~name` every one
    containing it.
  - A site starts with a list of the usual tracking and campaign parameters
    (`utm_source`, `gclid`, `fbclid`, …).
  - `ignore_query_params` is written the same way.
- `link_not_canonical` can be legitimate: in a shop, every category link to an
  article whose canonical is the plain article URL is a link to a non-canonical
  URL. A sloppy link and a deliberate variant can't be told apart
  automatically, so it is a warning, and the deliberate cases are silenced with
  ignore rules (see below).

### Ignore rules
Any issue can be legitimate on a particular site: a `noindex` imprint page, a
deliberate non-canonical link. An **ignore rule** silences issues of one `kind`
for:
- one page (exact path), or
- all pages matching a path pattern (regex), e.g. `^/kategorie/`,
- optionally narrowed to one fingerprint (for link issues: one link target).

To switch a kind off for the whole site, use `disabled_checks`, which lists
kinds. A kind that is switched off is not recorded at all; its open issues
resolve as the pages are scanned again.

Ignored issues are still recorded, with `ignored` set. They don't count as
errors or warnings, don't appear as tags, aren't in the default lists and
aren't in the report email, but they can be listed, so nothing is hidden for good. Deleting
a rule brings its issues back at once.

Rules match by path, not by page id, so they survive a page being scrapped and
found again. For the link issues, the path is that of the page carrying the
issue (the source page).

### Site-level issues
Issues about the site as a whole have no page. Ignore rules don't reach them;
`disabled_checks` does.

| Kind                  | Severity | Detects                                                        |
|-----------------------|----------|----------------------------------------------------------------|
| `site_unreachable`    | error    | none of the `always_scan` pages got a response (DNS, connection, timeout), after their retries |
| `origin_redirect`     | warning  | `/` redirects to another origin, e.g. to `www.`, so the site was probably created with the wrong origin |
| `robots_disallow_all` | warning  | `robots.txt` has `Disallow: /` for all agents and allows nothing again (not reported with `expect_noindex`) |
| `sitemap_invalid`     | warning  | a sitemap named in `robots.txt` or in a sitemap index is missing or is not a sitemap; one issue per file. A missing `/sitemap.xml` that nothing names is fine. |
| `broken_link`, `link_to_redirect`, `link_not_canonical` | as above | the same checks for a page whose source is a sitemap: "The sitemap lists /x, which returns 404" |

`site_unreachable` and `origin_redirect` are decided when an `always_scan` page
or `/` is scanned; the other two when the sitemaps are read. A kind is only
resolved by a reading that could judge it: a `robots.txt` that timed out says
nothing about `robots_disallow_all`.

### TYPO3 details (from the TYPO3 sources)
- **Oops**: the default text of the content exception handler is
  `Oops, an error occurred! Code: %s` (v9–v12) and
  `Oops, an error occurred! Request: {requestId}` (v13). The full-page
  production error uses the title `Oops, an error occurred!`. TYPO3 4.x spells
  it `Oops, an error occured!`. The checker matches
  `Oops, an error occurr?ed` case-insensitively and puts the code or request id
  into the issue details. The text can be changed per site through
  `config.contentObjectExceptionHandler.errorMessage`, which is what
  `error_patterns` is for.
- **Page is being generated**: TYPO3 up to 7.6 answers with status 503,
  `Retry-After: 3600`, a `<meta http-equiv="refresh" content="10">` and the
  text `<strong>Page is being generated.</strong>` while another process
  renders the page. The temporary cache entry lives about 30 s. The text is
  configurable (`config.message_page_is_being_generated`), so detection uses
  the 503 plus the meta refresh as well as the default text. The page is
  retried after 60 s and the `Retry-After` of one hour is ignored. TYPO3 8.7
  and later no longer do this.
- **WordPress maintenance**: during updates WordPress answers 503 with
  "Briefly unavailable for scheduled maintenance. Check back in a minute."
  This is retried after 5 min.

### Candidates for later
Missing `<title>`, slow responses, mixed content, links to development hosts
(`localhost`, `*.ddev.site`), old `<link 123>` RTE tags in the output,
soft 404s (200 with a "not found" page), pages listed in the sitemap that are
broken or `noindex` (already visible through the `in_sitemap` filter).

## 5. Data model

SQLite through `sqlx`, migrations embedded in the binary. Timestamps are unix
seconds (`INTEGER`), which keeps the "what is due" query simple. The API
returns them as RFC 3339.

```sql
CREATE TABLE sites (
    id                  INTEGER PRIMARY KEY,
    origin              TEXT NOT NULL UNIQUE,      -- https://www.example.org
    name                TEXT NOT NULL,
    expect_noindex      INTEGER NOT NULL DEFAULT 0,
    stopped             INTEGER NOT NULL DEFAULT 0,

    -- settings
    pages_per_minute    INTEGER NOT NULL DEFAULT 10, -- the crawl rate
    max_pages           INTEGER NOT NULL DEFAULT 5000,
    exclude_patterns    TEXT NOT NULL DEFAULT '[]', -- JSON array of regexes on path+query
    ignore_query_params TEXT NOT NULL DEFAULT '[]', -- JSON array, e.g. ["^utm_","fbclid"]
    canonical_ignore_params TEXT NOT NULL DEFAULT '[]', -- JSON array, e.g. ["utm_source","^tw_"]
    pagination_selectors TEXT NOT NULL DEFAULT '[]', -- JSON array of CSS selectors, e.g. [".pagination"]
    error_patterns      TEXT NOT NULL DEFAULT '[]', -- JSON array of regexes
    disabled_checks     TEXT NOT NULL DEFAULT '[]', -- JSON array of checker ids
    notify_emails       TEXT NOT NULL DEFAULT '[]', -- JSON array

    -- crawl bookkeeping
    throttle_factor     INTEGER NOT NULL DEFAULT 1, -- 1 = the set rate; doubled on faults, the rate is divided by it
    backoff_until       INTEGER,                    -- no requests before this time
    fault_streak        INTEGER NOT NULL DEFAULT 0,
    clean_streak        INTEGER NOT NULL DEFAULT 0,
    last_request_at     INTEGER,
    sitemap_checked_at  INTEGER,                    -- NULL = not read in this crawl yet
    crawl_seq           INTEGER NOT NULL DEFAULT 0, -- number of the current (or last) crawl
    crawl_started_at    INTEGER,
    crawl_finished_at   INTEGER,                    -- NULL while the crawl runs
    last_crawl_s        INTEGER,                    -- how long the last finished crawl took
    last_crawl_pages    INTEGER,                    -- how many pages and files it left

    created_at          INTEGER NOT NULL,
    updated_at          INTEGER NOT NULL
);

CREATE TABLE pages (
    id              INTEGER PRIMARY KEY,
    site_id         INTEGER NOT NULL REFERENCES sites(id) ON DELETE CASCADE,
    path            TEXT NOT NULL,                  -- path + query, e.g. /produkte/?page=2

    -- where it was found
    source_kind     TEXT NOT NULL,                  -- seed | link | pagination | redirect | sitemap
    source_page_id  INTEGER REFERENCES pages(id) ON DELETE CASCADE,
    source_url      TEXT,                           -- sitemap URL for source_kind = sitemap
    always_scan     INTEGER NOT NULL DEFAULT 0,
    in_sitemap      INTEGER NOT NULL DEFAULT 0,
    discovered_at   INTEGER NOT NULL,

    -- scheduling
    next_scan_at    INTEGER,                        -- due when <= now; NULL = waits for nothing
    crawl_seq       INTEGER NOT NULL DEFAULT 0,     -- the crawl that reached the page last
    attempt         INTEGER NOT NULL DEFAULT 0,     -- > 0 while retrying
    last_scanned_at INTEGER,
    scan_count      INTEGER NOT NULL DEFAULT 0,
    not_found_streak INTEGER NOT NULL DEFAULT 0,

    -- result of the last scan
    status          INTEGER,                        -- HTTP status, NULL if the fetch failed
    fetch_error     TEXT,                           -- e.g. "timeout", "dns"
    content_type    TEXT,
    redirect_to     TEXT,                           -- absolute URL
    response_ms     INTEGER,
    title           TEXT,
    indexable       INTEGER,                        -- NULL for non-HTML

    -- issue summary, kept in sync by the issue code
    open_errors     INTEGER NOT NULL DEFAULT 0,
    open_warnings   INTEGER NOT NULL DEFAULT 0,
    had_issues      INTEGER NOT NULL DEFAULT 0,

    UNIQUE (site_id, path)
);
CREATE INDEX pages_due    ON pages (site_id, next_scan_at) WHERE next_scan_at IS NOT NULL;
CREATE INDEX pages_source ON pages (source_page_id);

CREATE TABLE issues (
    id              INTEGER PRIMARY KEY,
    site_id         INTEGER NOT NULL REFERENCES sites(id) ON DELETE CASCADE,
    page_id         INTEGER REFERENCES pages(id) ON DELETE CASCADE, -- NULL = site-level
    kind            TEXT NOT NULL,                  -- not_found, noindex, typo3_oops, …
    severity        TEXT NOT NULL,                  -- error | warning | info
    fingerprint     TEXT NOT NULL DEFAULT '',       -- tells apart several issues of one kind
                                                    -- on one page (broken_link: target path)
    message         TEXT NOT NULL,
    details         TEXT NOT NULL DEFAULT '{}',     -- JSON: status, matched text, target, …
    related_page_id INTEGER REFERENCES pages(id) ON DELETE CASCADE, -- broken_link: the target
    first_seen_at   INTEGER NOT NULL,
    last_seen_at    INTEGER NOT NULL,
    resolved_at     INTEGER,                        -- NULL = open
    ignored         INTEGER NOT NULL DEFAULT 0,     -- matched by an ignore rule
    ignore_rule_id  INTEGER REFERENCES ignore_rules(id) ON DELETE SET NULL, -- which one
    notified_at     INTEGER
);

CREATE TABLE ignore_rules (
    id              INTEGER PRIMARY KEY,
    site_id         INTEGER NOT NULL REFERENCES sites(id) ON DELETE CASCADE,
    kind            TEXT NOT NULL,
    path            TEXT,                           -- exact page path, or
    path_pattern    TEXT,                           -- regex on the page path (one of the two is set)
    fingerprint     TEXT,                           -- NULL = any
    note            TEXT NOT NULL DEFAULT '',
    created_at      INTEGER NOT NULL
);
-- DNS tracking, see section 10. sites also has
--   dns_check_at INTEGER  -- when the records are looked up next; NULL = at once
CREATE TABLE dns_records (
    id              INTEGER PRIMARY KEY,
    site_id         INTEGER NOT NULL REFERENCES sites(id) ON DELETE CASCADE,
    name            TEXT NOT NULL,                  -- www.example.org, example.org, _dmarc.example.org
    record_type     TEXT NOT NULL,                  -- A, AAAA, CNAME, MX, NS, TXT
    rdata           TEXT NOT NULL DEFAULT '[]',     -- JSON array of the values, sorted; [] = no such record
    first_seen_at   INTEGER NOT NULL,
    checked_at      INTEGER NOT NULL,               -- the last lookup that got an answer
    changed_at      INTEGER,                        -- NULL = unchanged since the first lookup
    UNIQUE (site_id, name, record_type)
);

CREATE TABLE dns_changes (
    id              INTEGER PRIMARY KEY,
    site_id         INTEGER NOT NULL REFERENCES sites(id) ON DELETE CASCADE,
    name            TEXT NOT NULL,
    record_type     TEXT NOT NULL,
    old_rdata       TEXT NOT NULL,                  -- JSON arrays, as in dns_records.rdata
    new_rdata       TEXT NOT NULL,
    changed_at      INTEGER NOT NULL
);
CREATE INDEX dns_changes_site ON dns_changes (site_id, changed_at);

-- Reports, see section 11.
CREATE TABLE reports (
    id                INTEGER PRIMARY KEY,
    site_id           INTEGER NOT NULL REFERENCES sites(id) ON DELETE CASCADE,
    created_at        INTEGER NOT NULL,
    crawl_finished_at INTEGER,                      -- the last crawl that ended while it collected
    pages             INTEGER,                      -- the site's numbers when it was closed
    errors            INTEGER,
    warnings          INTEGER,
    closed_at         INTEGER                       -- NULL = the one that is collecting
);
CREATE UNIQUE INDEX reports_open ON reports (site_id) WHERE closed_at IS NULL;

CREATE TABLE report_entries (
    id          INTEGER PRIMARY KEY,
    report_id   INTEGER NOT NULL REFERENCES reports(id) ON DELETE CASCADE,
    kind        TEXT NOT NULL,                      -- issue_opened | page_gone | dns_changed
    path        TEXT,                               -- the page; NULL = the site as a whole
    issue_id    INTEGER,                            -- issue_opened only; no foreign key
    issue_kind  TEXT,
    severity    TEXT,
    message     TEXT NOT NULL,                      -- the issue's message, the page's title, the DNS change
    at          INTEGER NOT NULL
);

CREATE UNIQUE INDEX issues_open ON issues (site_id, ifnull(page_id, 0), kind, fingerprint)
    WHERE resolved_at IS NULL;
CREATE INDEX issues_page ON issues (page_id, resolved_at);
CREATE INDEX issues_kind ON issues (site_id, kind) WHERE resolved_at IS NULL;
```

Notes:
- **Scrapping is a delete** of the pages whose `crawl_seq` is behind the
  site's when a crawl ends. Their issues go with them, and
  `source_page_id … ON DELETE CASCADE` takes what hangs on them. The `broken_link`
  issue on a source page goes away when its target page is deleted
  (`related_page_id`).
- **Sources form a tree.** A page's source was reached before the page in the
  same crawl, so there are no cycles. When a path is added to `always_scan`, its page becomes
  a `seed` with no source, which takes it out of any subtree.
- **Tags** need no table: they are the distinct `kind`s of a page's open,
  non-ignored issues.
- **`issues.ignored`** is set when an issue is opened and recomputed for the
  site whenever an ignore rule is created or deleted. `open_errors` and
  `open_warnings` don't count ignored issues.
- **States** are computed: site `stopped` → `stopped`; `throttle_factor > 1` or
  `backoff_until` in the future → `throttled`; `crawl_finished_at` is `NULL` or any page is due → `crawling`;
  otherwise `idle`. Page `attempt > 0` → `retrying`; `next_scan_at <= now` →
  `queued`; otherwise `done`. `fetching` comes from the worker's memory.
- **Resolved issues** are kept for 90 days (configurable) and then pruned.
  `pages.had_issues` survives the pruning and feeds the scan priority.
- There is no scan history table and no table of crawls. A page stores its
  last result only, a site the duration of its last crawl. The reports (§11)
  are the one piece of history: a site's numbers per day and what got worse.
- `issues.notified_at` and `sites.notify_emails` come from the first plan of
  the email and are not used: the report has its own tables, and its
  recipients are part of the installation.

## 6. Configuration

`nachtwache.toml` holds only what belongs to the installation. Sites and their
settings live in the database and are managed through the API. In the container
the same settings are given as environment variables, which win over the file
(see [deployment.md](deployment.md)).

The dashboard is read-only (it has no database, only a cache) and uses only the
`GET` endpoints. The write endpoints (creating sites, start / stop / rescan,
ignore rules) are used by a small static admin frontend hosted on a separate
Apache server (see [frontend.md](frontend.md)), or by hand with curl.

The settings are flat keys, so each one maps to exactly one environment
variable: `api_tokens` is `NACHTWACHE_API_TOKENS`, `report_time` is
`NACHTWACHE_REPORT_TIME`. Sources, later ones win: built-in defaults,
`nachtwache.toml` (or the file named by `NACHTWACHE_CONFIG`), the environment.
Lists are comma-separated in the environment. A variable that is set to
nothing counts as not set.

Implemented so far (see `nachtwache.example.toml`):

```toml
bind = "127.0.0.1:8080"     # default: 0.0.0.0:$PORT if PORT is set, else 127.0.0.1:8080
api_tokens = ["…"]          # at least one, each at least 16 characters
var_dir = "var"             # the database is <var_dir>/nachtwache.sqlite
cors_origins = []           # origin of the admin frontend, if it is on another domain
static_dir = "ui"           # development only: serve the admin frontend; unset by default

user_agent = "nachtwache/0.1.0"
max_concurrent_requests = 16    # across all sites
request_timeout_s = 30
max_body_bytes = "5M"           # of the decompressed HTML; the rest is cut off
                                # (`page_too_large`). Bytes, or K/M/G in steps of 1024
rescan_after_h = 24             # from the start of one crawl of a site to the start of the next

# the daily report (section 11); without a sender or without a recipient no email goes out
report_sender = "nachtwache <nachtwache@example.org>"
report_recipients = ["ops@example.org"]
report_time = "07:00"           # when it goes out, e.g. "8:00"
report_timezone = "Europe/Berlin"

sendmail_path = "/usr/sbin/sendmail"   # the email is handed to it, unless:
smtp_host = "smtp.example.org"  # optional: send through this server instead
smtp_port = 587                 # default: the usual port of smtp_tls
smtp_username = "…"             # without it: no login
smtp_password = "…"
smtp_tls = "starttls"           # starttls (587) | tls (465) | none (25)
```

Planned, added as the features that need them are built:

```toml
resolved_issue_retention_days = 90
```

## 7. Project structure

```
nachtwache/
├── Cargo.toml
├── nachtwache.example.toml
├── migrations/                 # sqlx migrations
├── docs/
│   ├── plan.md
│   ├── api.md
│   └── frontend.md
├── ui/                         # static admin frontend, deployed to a web server
├── src/
│   ├── main.rs                 # read config, open DB, start crawler + API
│   ├── lib.rs                  # the modules; main.rs only wires them up
│   ├── config.rs
│   ├── app.rs                  # AppState: pool, http client, crawler handle
│   ├── origin.rs               # Origin: any URL reduced to scheme + host + port
│   ├── site.rs                 # SiteState, SiteSettings and their validation
│   ├── page.rs                 # PageState, SourceKind
│   ├── time.rs                 # unix seconds in the database, RFC 3339 in the API
│   ├── size.rs                 # sizes as people write them: "5M"
│   ├── dns.rs                  # DNS tracking: which names, the lookups, the daily task
│   ├── report/
│   │   ├── mod.rs              # the kinds of entries, closing the reports, the daily task
│   │   ├── text.rs             # the text of the email
│   │   └── mail.rs             # sending it: sendmail, or SMTP (lettre)
│   │
│   ├── api/
│   │   ├── mod.rs              # router
│   │   ├── auth.rs             # bearer token middleware
│   │   ├── error.rs            # ApiError → JSON
│   │   ├── extract.rs          # path and JSON extractors that fail with ApiError
│   │   ├── pagination.rs       # ListQuery extractor + Paginated<T> envelope for all lists
│   │   ├── system.rs           # health
│   │   ├── sites.rs            # CRUD, start / rescan / stop
│   │   ├── pages.rs            # page list, page detail, tags
│   │   ├── issues.rs           # issue lists, per site and across sites
│   │   ├── ignore_rules.rs     # ignore rules, "ignore this issue"
│   │   ├── dns.rs              # DNS records and their changes
│   │   └── report.rs           # the report's settings, a test email
│   │
│   ├── crawl/
│   │   ├── mod.rs              # Crawler: one worker per site, reacts to create/delete/start/stop;
│   │   │                       # beginning and ending a crawl;
│   │   │                       # CrawlerHandle: how the API wakes it and sees what it fetches
│   │   ├── worker.rs           # the per-site loop: wait for the rate, scan the next due page
│   │   ├── scan.rs             # one page: fetch, final answer or temporary fault, store
│   │   ├── throttle.rs         # site rate and slow-down, retry delays
│   │   ├── fetch.rs            # reqwest wrapper (no auto-redirect, body limit, request slots)
│   │   ├── links.rs            # link extraction and URL normalization
│   │   ├── scrap.rs            # taking in what a crawl finds: new pages, reached pages
│   │   ├── sitemap.rs          # sitemap, sitemap index, gzip; the reading at the start of a crawl
│   │   └── robots.rs           # Sitemap: lines, Disallow: /
│   │
│   ├── checks/
│   │   ├── mod.rs              # PageContext, CheckSettings, the list of checkers, run()
│   │   ├── http.rs             # error statuses, failed requests, redirects, non-HTML
│   │   ├── indexing.rs         # noindex / indexable / canonical
│   │   ├── typo3.rs            # oops, t3://, exception page, "being generated"
│   │   ├── wordpress.rs        # critical error, database error, maintenance page
│   │   ├── php.rs
│   │   ├── content.rs          # empty page, custom patterns
│   │   └── source.rs           # what a scanned page says about the page linking to it
│   │
│   ├── issues/
│   │   ├── mod.rs              # Severity, the kinds, Finding
│   │   ├── sync.rs             # findings → open / refresh / resolve, on the page and its source
│   │   └── ignore.rs           # ignore rules: matching and validation
│   ├── html.rs                 # cached selectors, text excerpts
│   └── db/
│       ├── mod.rs              # pool, WAL, migrations
│       ├── sites.rs
│       ├── pages.rs
│       ├── issues.rs           # issues, tag counts, the issue counters on pages
│       ├── dns.rs              # DNS records and their changes
│       ├── reports.rs          # reports and their entries
│       └── ignore_rules.rs
└── tests/
    ├── common/                 # the app on a temporary database, driven through its router;
    │                           # a local test website and a crawl setup on top of both
    ├── api_sites.rs            # one file per API area
    ├── api_pagination.rs
    ├── crawl.rs                # crawl the local test website end to end
    ├── issues.rs               # issues, tags and ignore rules end to end
    └── report.rs               # what a crawl notes, the email, how it leaves
```

Each checker is tested next to its code with small pieces of HTML.

Dependencies: `tokio`, `axum`, `tower-http`, `reqwest` (rustls), `sqlx`
(sqlite), `scraper`, `flate2`, `url`, `regex`, `hickory-resolver`, `psl`, `serde`,
`serde_json`, `toml`, `jiff`, `lettre`, `tracing`, `thiserror`, `anyhow`;
`wiremock` for tests.

## 8. Milestones

1. **Skeleton**: config, database, migrations, API with auth, site CRUD.
2. **Crawl loop**: worker per site, fetching, link extraction, sources,
   scrapping, scheduling, retries and throttling; page endpoints and states;
   start / rescan / stop.
3. **Checkers**: the pipeline, the first set of checkers, issues, tags,
   `broken_link` on source pages; issue endpoints and filters.
4. **Sitemaps and site-level checks**: robots.txt, sitemaps, `in_sitemap`,
   site-level issues.
5. **Admin frontend**: the static UI from [frontend.md](frontend.md).
6. **Daily report by email** (§11) and cleanup jobs (pruning resolved issues).

## 9. Open questions

- **One source per page.** A broken page shows up as `broken_link` on one
  source page only. If three pages link to it and the first one is fixed, the
  next crawl finds the broken page through the second page and reports it
  there. Storing every link (a `links` table) would report all
  three at once and scrap pages exactly when the last link is gone, at the
  cost of a much larger table. The plan follows the single-source design.
- **Site list from Uptime Kuma.** Uptime itself is covered by a separate
  Uptime Kuma instance and is not nachtwache's job. An idea, not decided: read
  Kuma's `/metrics` and create sites from its HTTP monitors (reduced to their
  origins). If done, it should only ever add sites, never delete them, since
  deleting loses pages, issues and ignore rules, and it needs a list of
  excluded origins so that a site deleted by hand is not added again. The
  dashboard can't do this instead, because it is read-only. The alternatives
  are a site list in the config file or adding sites by hand through the API.
- **`stopped` is permanent** until `start` is called. Should it lift itself the
  next day instead?
- **External links and assets** are not checked. Broken images would be the
  most useful addition here.
- **robots.txt `Disallow`** is not obeyed, since these are our own sites.

## 10. DNS tracking

The DNS records of every site are looked up about once a day, and every
change is kept. The reason is mail: an SPF record that is edited or lost
breaks the mail of a domain without anything on the website showing it. The
same goes for a moved `A` record or changed name servers.

**Which names.** For a site at `https://www.example.org`:

| Name                 | Types                              |
|----------------------|------------------------------------|
| `www.example.org`    | `A`, `AAAA`, `CNAME`, `MX`, `NS`, `TXT` |
| `example.org`        | the same                           |
| `_dmarc.example.org` | `TXT`                              |

- The first is the host of the site's origin, whatever subdomain that is.
- The second is its registrable domain: the part that is registered, by the
  public suffix list (`example.co.uk` for `shop.example.co.uk`). It is left
  out if the host is that domain already.
- SPF is a `TXT` record of the domain and DMARC one of `_dmarc.` below it, so
  both are covered.
- A site whose host is an IP address or a name without a dot has no records
  to track.
- A development or staging site (`expect_noindex`) is not tracked: its host
  is a preview address, and its DNS is not what goes live. Records that were
  stored before the setting was ticked stay, and tracking goes on from them
  when it is unticked.

**Lookups.**
- A task of its own, apart from the crawl: one site after the other, each
  24 hours after its last lookups. Stopped sites are looked up too; stopping
  is about requests to the site.
- A new site is looked up at once, and so is a site whose lookup was asked
  for through the API.
- The name servers the system is configured with are asked (`resolv.conf`),
  without a cache of our own.
- "No such record" is an answer: the empty one. No answer at all (a timeout,
  a failing name server) says nothing: the stored record stays as it is, and
  the site is looked up again after an hour.
- For a name that is an alias, the answers are those of its target, as for
  any other client. The `CNAME` itself is tracked as well.

**What is stored.**
- Per name and type, the values of the last answer, sorted, so the order in
  which a server lists them makes no difference. A `TXT` record sent in
  several pieces is one value. Host names are lower case without the final dot;
  an `MX` value is `10 mail.example.org`.
- The first answer is the starting point and no change. Every later answer
  that differs is one row in `dns_changes` with the values before and after.
  A record that appears or goes is a change like any other.
- Changes are never pruned: there are few, and the old ones are the point.

**What is not done.**
- Changes are not issues, and nothing is checked for being right (a valid
  SPF syntax, an address that matches the server). The history is there to be
  read: in the admin frontend and through the API. Every change is also
  named in the daily report (§11).
- Services that answer with changing addresses (some CDNs and load balancers)
  produce a change with every difference. If that turns out to be noise, a
  per-site list of names and types to leave out is the remedy.
- DKIM records are not tracked: their names contain a selector that cannot be
  guessed.

## 11. Reports

Once a day one email says what got worse, for all sites together. It is not
a list of all issues: those are in the API. It names what is new, and gives
the numbers of every site. It goes out every day, also when nothing is new.

**Collecting.** Every site has one report that is collecting (`reports`,
`closed_at IS NULL`). It is made by the first thing there is to note, and
things are noted where they happen, in the same transaction:

| Entry          | Noted when                                                        |
|----------------|-------------------------------------------------------------------|
| `issue_opened` | an `error` or `warning` is opened (`issues::sync`). Not `info`, and not an issue that an ignore rule silences. |
| `page_gone`    | a crawl ends without having reached a page (`crawl::finish_if_done`), see below |
| `dns_changed`  | a DNS record differs from the last answer (`dns::store`)           |

The numbers of a site are not collected. They are taken when the report is
closed (below).

**Pages that are gone.** A page that starts to answer 404 gets a `not_found`
issue and is reported through it. `page_gone` is for the other way a page
goes: nothing leads to it any more, so the crawl does not reach it and
scraps it. Not every scrapped page is worth a line:

- only a page that answered with 2xx at its last scan: a broken page was
  reported when it broke, a redirect is no loss;
- only a page whose own link is gone (its source page was reached and no
  longer leads to it) or that the sitemap no longer lists. What was only
  found through a page that is scrapped as well is left out; that page stands
  for them;
- not a page a sitemap still lists: it is a record that is not in this
  week's sample (§3);
- not the later pages of a paginated list.

A newly found page that works is not noted at all.

**The email.** At `report_time` (in `report_timezone`) the reports of all
sites are closed, and together they become one plain-text email. A site that
has nothing collecting gets a report at that moment, so every site has one
per day. Each report is closed with the numbers the site has right then: its
pages and its open errors and warnings that count (site-level issues
included). What happens after that goes into the next reports, so everything
is reported once.

```
Subject: nachtwache: 2 new errors, 1 page gone, 1 DNS change on 2 sites

Customer A (https://www.example.org)
  412 pages (-3), 5 errors (+2), 12 warnings
  New issues: 2 errors
    error    /produkte/alt  not_found: …
    error    /produkte/  broken_link: …
  Pages gone: 1
    /team/mueller  (Team: Müller)

https://www.example.net
  96 pages, 0 errors, 1 warning, crawl running
  DNS changes: 1
    example.net TXT: removed "v=spf1 -all"; added "v=spf1 ~all"

Nothing new on the other 40 sites:
  Customer B: 3 errors, 12 warnings
  Customer C: 1 error (-1), 0 warnings
  38 without errors and warnings

All 42 sites: 12345 pages, 23 errors, 110 warnings.
```

- The sites with something new come first, those with the most new errors
  at the top.
- The other sites are one line each if they have open errors or warnings,
  and are only counted if they have none.
- On a day on which nothing is new, the email is that list and the totals,
  with the subject `nachtwache: nothing new, 23 errors and 110 warnings open`.
  Without any site there is no email.
- The numbers carry the difference to the site's report of the day before.
- A site in the middle of a crawl is in the email like any other, marked
  `crawl running`. Its issues are those of the last crawl as far as this
  one has not looked yet, so the numbers are valid at any moment; only the
  page count still includes pages the crawl may scrap at its end. What the
  crawl finds after the email is in the next one.
- Of each kind at most 10 lines are listed per site; the rest is counted
  ("… and 12 more"). A new site's first crawl therefore stays short.
- A new issue that is resolved or ignored again when the email is made is
  not listed, only counted ("2 more came and went"). A site with nothing
  else counts as having nothing new.
- The last line has the numbers across all sites.

**Sending.**
- The email goes out only if `report_sender` and at least one of
  `report_recipients` are set. Without them the reports are closed every day
  all the same.
- It is handed to the server's `sendmail` (`sendmail_path`, called as
  `sendmail -i -f <sender> -- <recipients>` with the email on its input).
  SMTP is the option for where there is none, as in the container image:
  with `smtp_host` set the email goes through that server and `sendmail` is
  not used. With a sender and a recipient but neither a `sendmail` at the
  path nor an `smtp_host`, the app does not start.
- A failed delivery is tried again three times, 10 minutes apart, and then
  given up with an error in the log. The entries stay in the database.
- The schedule is the app's own (`report::run`); no cron job is needed. A
  process that is not running at `report_time` sends nothing that day, and
  the next email covers both days.
- Closed reports are kept for 90 days.

**What is not done.**
- No API endpoint for the reports themselves yet; the tables are there for
  one. The API shows the settings and sends a test email (`/report`,
  [api.md](api.md#report-email)).
- No recipients per site. `sites.notify_emails` from the first plan is
  stored and not used.
- Nothing is said about what got better, other than through the numbers.
