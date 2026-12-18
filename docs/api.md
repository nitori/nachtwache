# nachtwache — API Plan

Status: draft. Concepts (site, page, issue, tag, states) are defined in
[plan.md](plan.md#2-concepts).

## Conventions

- **Base path**: `/api/v1`
- **Auth**: `Authorization: Bearer <token>` on everything except `GET /health`.
- **Readers and writers**: the dashboard is read-only and uses only the `GET`
  endpoints. `POST`, `PATCH` and `DELETE` are used by the admin frontend
  ([frontend.md](frontend.md)) and by scripts.
- **Format**: JSON. Timestamps are RFC 3339 in UTC. IDs are integers.
- **Errors**:
  ```json
  { "error": "not_found", "message": "site 42 does not exist" }
  ```
  with a matching HTTP status. Validation errors (`422`) add
  `"fields": { "url": "not a valid URL" }`.
- **Lists**: every endpoint that returns a list is paginated and uses the same
  envelope, without exception:
  ```json
  {
    "items": [ … ],
    "total": 1873,
    "limit": 50,
    "offset": 50,
    "links": {
      "self": "/api/v1/sites/4/pages?has_issues=true&limit=50&offset=50",
      "prev": "/api/v1/sites/4/pages?has_issues=true&limit=50&offset=0",
      "next": "/api/v1/sites/4/pages?has_issues=true&limit=50&offset=100"
    }
  }
  ```
  - Query: `?limit=50&offset=0`. `limit` defaults to 50 and is capped at 500;
    a larger value is clamped, not rejected.
  - `total` is the number of items matching the filters, across all pages.
  - `limit` and `offset` echo the values that were actually applied.
  - `links.prev` is `null` on the first page and `links.next` is `null` on the
    last. `self` is always set. A client pages by following `next` until it is
    `null`.
  - The links keep all filter and sort parameters of the request and carry the
    applied `limit` and `offset`. They are paths without scheme and host, so
    they stay correct behind a reverse proxy; the client resolves them against
    the base URL it already uses.
  - Lists are never embedded in other objects. An object that owns a list
    carries a count, and the list has its own endpoint.

  On the server this is one generic `Paginated<T>` response type and one
  `Pagination` query extractor shared by all list handlers, so a client needs
  one piece of paging code as well.
- **Filters**: plain query parameters. A parameter given several times is
  OR-ed (`?tag=noindex&tag=not_found`).

## Overview

| Method | Path                                    | Purpose                                         |
|--------|-----------------------------------------|-------------------------------------------------|
| GET    | `/health`                               | Liveness, no auth                               |
|        | **Sites**                               |                                                 |
| GET    | `/sites`                                | All sites with state and counters               |
| POST   | `/sites`                                | Create a site                                   |
| GET    | `/sites/{site_id}`                      | One site                                        |
| PATCH  | `/sites/{site_id}`                      | Change name or settings                         |
| DELETE | `/sites/{site_id}`                      | Delete the site with all pages and issues       |
|        | **Crawl control**                       |                                                 |
| POST   | `/sites/{site_id}/start`                | Resume a stopped site                           |
| POST   | `/sites/{site_id}/rescan`               | Begin a new crawl now                           |
| POST   | `/sites/{site_id}/stop`                 | Stop all crawling of the site                   |
|        | **Inside a site**                       |                                                 |
| GET    | `/sites/{site_id}/pages`                | Pages, filterable by tag, state, status, …      |
| GET    | `/sites/{site_id}/pages/{page_id}`      | One page with its issues and source             |
| POST   | `/sites/{site_id}/pages/rescan`         | Scan the pages a filter matches again now       |
| POST   | `/sites/{site_id}/pages/{page_id}/rescan` | Scan one page again now                       |
| GET    | `/sites/{site_id}/tags`                 | Tags with page counts                           |
| GET    | `/sites/{site_id}/issues`               | Issues of the site                              |
| POST   | `/sites/{site_id}/issues/{issue_id}/ignore` | Ignore this kind of issue on this page      |
| GET    | `/sites/{site_id}/ignore-rules`         | Ignore rules of the site                        |
| POST   | `/sites/{site_id}/ignore-rules`         | Create an ignore rule                           |
| DELETE | `/sites/{site_id}/ignore-rules/{rule_id}` | Delete an ignore rule                         |
| GET    | `/sites/{site_id}/dns`                  | DNS records of the site's host and domain       |
| GET    | `/sites/{site_id}/dns/changes`          | History of their changes                        |
| POST   | `/sites/{site_id}/dns/check`            | Look the records up again now                   |
|        | **Across sites**                        |                                                 |
| GET    | `/issues`                               | Issues of all sites                             |
| GET    | `/kinds`                                | Every kind of issue there is                    |
|        | **Report email**                        |                                                 |
| GET    | `/report`                               | How the daily report email is set up            |
| POST   | `/report/test`                          | Send a test email the way the report goes       |

---

## Sites

### Site object
```json
{
  "id": 4,
  "origin": "https://www.example.org",
  "name": "Example GmbH",
  "state": "crawling",
  "expect_noindex": false,
  "always_scan": ["/"],
  "settings": {
    "pages_per_minute": 10,
    "max_pages": 5000,
    "exclude_patterns": ["^/suche/"],
    "ignore_query_params": ["^utm_", "fbclid", "gclid"],
    "canonical_ignore_params": ["utm_source", "gclid", "^tw_"],
    "pagination_selectors": [".pagination"],
    "error_patterns": [],
    "disabled_checks": [],
    "notify_emails": []
  },
  "crawl": {
    "pages_total": 1873,
    "files": 41,
    "pages_queued": 212,
    "pages_new": 0,
    "pages_retrying": 1,
    "current_page": "/produkte/alpha/",
    "last_scan_at": "2026-12-04T16:20:00Z",
    "started_at": "2026-12-04T13:05:00Z",
    "finished_at": null,
    "next_crawl_at": null,
    "last_duration_s": 11820,
    "last_pages": 1914,
    "pages_per_minute": 10,
    "throttled_until": null
  },
  "issues": {
    "errors": 7,
    "warnings": 14,
    "pages_with_issues": 18
  },
  "created_at": "2026-12-01T09:00:00Z",
  "updated_at": "2026-12-03T11:30:00Z"
}
```

`state`:

| State       | Meaning                                                              |
|-------------|----------------------------------------------------------------------|
| `crawling`  | A crawl is running, or pages wait for a scan that was asked for.     |
| `idle`      | The last crawl has ended. `crawl.next_crawl_at` says when the next begins. |
| `throttled` | Scanning at a reduced rate after 429s or server errors.              |
| `stopped`   | Stopped through the API until `start` or `rescan` is called.         |

`settings.pages_per_minute` is the site's crawl rate: how many of its pages
are requested per minute, new ones and rescans alike. 10 by default, between
1 and 600; anything else is a `422`. `crawl.pages_per_minute` is the rate
that applies right now. It is the same number, or less (and possibly a
fraction) while the site is `throttled`.

A site is crawled in full crawls, one after the other
([plan.md](plan.md#full-crawls)). Each starts from the `always_scan` pages and
the sitemaps, follows the links, and ends when every page it reached has
been scanned; the pages it did not reach are then deleted.

- `crawl.started_at` and `crawl.finished_at` are those of the current crawl,
  or of the last one if none is running. `finished_at` is `null` while a
  crawl runs.
- `crawl.next_crawl_at` is when the next crawl begins: a day after the last
  one began, or at once if it took longer. `null` while a crawl runs and for
  a stopped site.
- `crawl.last_duration_s` is how long the last finished crawl took, in
  seconds from its first request to its last answer, waiting for retries
  and time spent stopped included. `crawl.last_pages` is how many pages and
  files it left. Both stay while the next crawl runs, and are `null` until
  the first crawl has ended.
- While a crawl runs, `crawl.pages_total` still counts pages the crawl has
  not reached yet.

`crawl.files` counts the linked files: URLs that answered 2xx with something
that is not HTML (PDFs, images, downloads) and have no open error or warning.
They are scanned like pages, so a link to a file that is gone is noticed, but
they are not pages: `crawl.pages_total`, the `ok` tag and the page list leave
them out. The page list shows them with `files=true`, `files=only` or
`tag=not_html`. A file that stops answering 2xx is listed again like any page
with a problem.

`issues.errors` and `issues.warnings` count open issues, including site-level ones.

### `GET /sites`
The overview list for the dashboard: every site object with `state`, `crawl`
and `issues`.

Query: `state`, `has_issues` (bool), `q` (name or origin contains),
`sort` (`name` default, `-errors`, `-last_scan_at`), `limit`, `offset`.

### `POST /sites`
```json
{ "url": "example.org/some/page", "name": "Example GmbH", "expect_noindex": false }
```
- `url` is required. It is reduced to its origin, and a missing scheme becomes
  `https://`. The example above creates `https://example.org`.
- `name` defaults to the host. `always_scan` defaults to `["/"]`. `settings`
  may be given in part.
- Returns `201` with the site object. Crawling starts right away.
- `409` if a site with that origin already exists.

### `PATCH /sites/{site_id}`
Any of `name`, `expect_noindex`, `always_scan`, `settings` (merged key by key).
The origin can't be changed; create a new site instead.

Two settings name query parameters, both written the same way: `name` is that
parameter, `^name` every one starting with it, `~name` every one containing it.

- `ignore_query_params` are removed from every URL before it is stored or
  fetched, so they never make a different page.
- `canonical_ignore_params` only make no difference when a link is compared
  with a canonical URL; the link is still fetched as written. A new site has
  the usual tracking parameters in it.

`pagination_selectors` are CSS selectors of pagination wrappers. Of the links
inside one, a page follows only the first 2, and the pages found that way
follow none: at most three pages of a paginated list are crawled. A new site
has the usual wrappers in it. An invalid selector is a `422`.

Changing `expect_noindex`, `error_patterns`, `canonical_ignore_params`,
`pagination_selectors` or `disabled_checks` takes effect
as pages are scanned again. Call `rescan` to apply it everywhere at once.

### `DELETE /sites/{site_id}`
`204`. Stops the crawl and deletes all pages and issues of the site.

---

## Crawl control

All three return `200` with the updated site object.

### `POST /sites/{site_id}/start`
Lifts `stopped`. A crawl that was running goes on where it stopped; the time
it was stopped counts into its duration.

If the site is not stopped (`crawling`, `idle` or `throttled`), the call is a
no-op: nothing is rescheduled, and it still returns `200` with the unchanged
site object. Calling it twice is therefore safe.

### `POST /sites/{site_id}/rescan`
Begins a new crawl now: it starts from the `always_scan` pages, the sitemaps
are read again, and retry counters and throttling are reset. Also lifts
`stopped`. Known pages and open issues are kept and updated as the crawl
reaches them; what it does not reach is deleted at its end. A crawl that was
running is given up, without a duration. Page rescans that were asked for
and not done yet are dropped: the crawl scans those pages anyway.

With `{ "forget_pages": true }` all pages and issues are deleted first and the
site is discovered from scratch.

### `POST /sites/{site_id}/stop`
Forces a complete stop. The request in flight is aborted, nothing more is
scanned, and the site stays `stopped` until `start` or `rescan`.

---

## Pages

### Page object
```json
{
  "id": 9131,
  "site_id": 4,
  "path": "/produkte/alpha/",
  "url": "https://www.example.org/produkte/alpha/",
  "state": "done",
  "tags": ["noindex", "broken_link"],
  "tag_counts": { "noindex": 1, "broken_link": 2 },
  "status": 200,
  "fetch_error": null,
  "content_type": "text/html; charset=utf-8",
  "redirect_to": null,
  "response_ms": 312,
  "title": "Alpha – Example GmbH",
  "indexable": false,
  "in_sitemap": true,
  "always_scan": false,
  "source": {
    "kind": "link",
    "page_id": 9001,
    "path": "/produkte/"
  },
  "open_errors": 1,
  "open_warnings": 1,
  "discovered_at": "2026-12-01T09:04:10Z",
  "last_scanned_at": "2026-12-04T09:12:44Z",
  "next_scan_at": null
}
```

`state`: `queued` (due for a scan), `fetching`, `retrying` (temporary fault,
waiting for the next attempt), `done`. While a crawl runs, a known page that
it has not reached yet is `done` too, with the result of the crawl before.

`next_scan_at` is set while the page waits for a scan: now for a queued page,
the time of the next attempt for a retrying one. It is `null` for a page that
is done; the next crawl scans it again.

`source.kind`: `seed`, `link`, `pagination` (a link inside a pagination: the
page is another page of the same list), `redirect`, `sitemap`. For `sitemap`, `source`
holds `url` (the sitemap's URL) instead of `page_id` and `path`.

`tags`: the kinds of the page's open issues, or `["ok"]` when its last scan
gave a result and it has no open error or warning. Info tags such as
`redirect` can appear next to `ok`. A page that is `queued` for its first scan
or `retrying` has no `ok`, so its tags can be empty.

`tag_counts`: the number of open issues behind each tag. It is more than 1
when a page has several issues of one kind, e.g. two broken links. `ok` is
not in it.

### `GET /sites/{site_id}/pages`

| Param        | Example            | Meaning                                              |
|--------------|--------------------|------------------------------------------------------|
| `has_issues` | `true`             | only pages with an open error or warning; `false` = only clean pages. Omit to show all pages. |
| `tag`        | `noindex`          | pages with this tag (`ok` works too)                 |
| `severity`   | `error`            | pages with an open issue of this severity            |
| `state`      | `queued`           | page state                                           |
| `status`     | `404`, `4xx`       | HTTP status or class of the last scan                |
| `in_sitemap` | `true`             |                                                      |
| `source_page_id` | `9001`         | pages that were found on this page                   |
| `files`      | `true`, `only`     | also list linked files, or only them. Default: files are left out (see below). |
| `q`          | `/produkte/`       | path contains                                        |
| `sort`       | `path` (default), `-open_errors`, `-last_scanned_at`, `next_scan_at` |    |
| `limit`, `offset` |               |                                                      |

The dashboard's default view is `?has_issues=true`; its "show all pages"
toggle drops the parameter.

### `GET /sites/{site_id}/pages/{page_id}`
The page object plus:
```json
{
  "children_count": 12,
  "ignored_issues": 1
}
```
`children_count` is the number of pages found through this page
(list: `/sites/{site_id}/pages?source_page_id={page_id}`).
The page's issues are at `/sites/{site_id}/issues?page_id={page_id}`.

### `POST /sites/{site_id}/pages/rescan`
Makes every page due now, ahead of everything else, that
`GET /sites/{site_id}/pages` lists for the same query parameters (`tag`,
`has_issues`, `state`, `status`, `q`, …). For "I fixed all of these, check
again".

- `limit`, `offset` and `sort` play no part: all matching pages are meant,
  not one page of the list.
- Without a filter it is the pages the list shows by default, so without
  linked files.
- Returns `202` with `{ "pages": 14 }`, the number of pages it made due.

### `POST /sites/{site_id}/pages/{page_id}/rescan`
Makes the page due now, ahead of everything else. For "I fixed it, check
again". Returns `202` with the page object. It works between two crawls as
well; no crawl is begun for it.

### `GET /sites/{site_id}/tags`
The groups for the dashboard's filter bar.
```json
{
  "items": [
    { "tag": "ok",          "severity": null,      "pages": 1855 },
    { "tag": "not_found",   "severity": "error",   "pages": 4 },
    { "tag": "broken_link", "severity": "error",   "pages": 3 },
    { "tag": "typo3_oops",  "severity": "error",   "pages": 1 },
    { "tag": "noindex",     "severity": "warning", "pages": 14 },
    { "tag": "redirect",    "severity": "info",    "pages": 31 }
  ],
  "total": 6, "limit": 50, "offset": 0,
  "links": { "self": "/api/v1/sites/4/tags?limit=50&offset=0", "prev": null, "next": null }
}
```
`ok` comes first, then the tags by severity and name. A tag's `severity` is the
most serious one among its open issues (`http_4xx` is a warning for 401/403 and
an error otherwise).

A page with several tags is counted in each of them. The list is short (at most
one entry per issue kind) but uses the common envelope like every other list.
Query: `limit`, `offset`.

---

## Issues

### Issue object
```json
{
  "id": 77,
  "site_id": 4,
  "page": { "id": 9001, "path": "/produkte/", "url": "https://www.example.org/produkte/" },
  "kind": "broken_link",
  "severity": "error",
  "message": "Links to /produkte/beta/, which returns 404",
  "details": { "target": "/produkte/beta/", "target_page_id": 9555, "status": 404 },
  "first_seen_at": "2026-12-03T09:10:00Z",
  "last_seen_at": "2026-12-04T09:11:02Z",
  "resolved_at": null,
  "ignored": false,
  "ignore_rule_id": null
}
```
`page` is `null` for site-level issues: `site_unreachable`,
`robots_disallow_all`, `origin_redirect`, `sitemap_invalid`, and the link kinds
(`broken_link`, `link_to_redirect`, `link_not_canonical`) when the page they
are about is only known from a sitemap. `?scope=site` lists them.

`severity`: `error`, `warning`, `info`.

`details` depends on the kind. Examples:

| Kind           | `details`                                                        |
|----------------|------------------------------------------------------------------|
| `not_found`    | `{ "status": 404 }`                                              |
| `http_5xx`     | `{ "status": 502, "attempts": 4 }`                               |
| `fetch_failed` | `{ "error": "timeout", "attempts": 4 }`                          |
| `noindex`      | `{ "meta_robots": "noindex,follow", "x_robots_tag": null }`      |
| `redirect`     | `{ "status": 301, "target": "https://www.example.org/neu/" }`    |
| `page_too_large` | `{ "limit_bytes": 5242880, "content_length": 13107200 }`; `content_length` is `null` when the server names none, which is the rule for compressed answers |
| `link_to_redirect` | `{ "link": "/produkte", "target_page_id": 9556, "status": 301, "redirects_to": "/produkte/" }` |
| `link_not_canonical` | `{ "link": "/kategorie/a/artikel-1/", "target_page_id": 9557, "canonical": "/artikel-1/" }` |
| `typo3_oops`   | `{ "match": "Oops, an error occurred! Code: 2026120409…", "count": 1 }` |
| `typo3_t3_link`| `{ "links": ["t3://page?uid=42"], "count": 1 }`                  |
| `php_error`    | `{ "match": "<b>Warning</b>: Undefined variable $x in … on line <b>12</b>" }` |

The full list of kinds is in [plan.md](plan.md#first-set).

### `GET /sites/{site_id}/issues` and `GET /issues`

| Param      | Example         | Meaning                                                |
|------------|-----------------|--------------------------------------------------------|
| `site_id`  | `4`             | `/issues` only                                         |
| `state`    | `open` (default), `resolved`, `all` |                                    |
| `severity` | `error`         | default: `error` and `warning` (no `info`)             |
| `kind`     | `typo3_oops`    |                                                        |
| `page_id`  | `9131`          |                                                        |
| `scope`    | `site`, `page`  | only site-level or only page issues                    |
| `ignored`  | `false` (default), `true`, `all` | whether to list ignored issues        |
| `since`    | `2026-12-04T00:00:00Z` | first seen at or after                          |
| `sort`     | `-first_seen_at` (default), `-last_seen_at`, `severity` |               |
| `limit`, `offset` |          |                                                        |

### `GET /kinds`
Every kind of issue nachtwache knows, for forms and filters, so that a client
doesn't carry a list of its own:

```json
{ "kind": "broken_link", "scope": "page" }
```

`scope` is `page` for kinds that are found on pages and can be ignored by
rule, and `site` for the [site-level kinds](plan.md#site-level-issues). All of
them are accepted in `settings.disabled_checks`. The usual list envelope.

---

## Ignore rules

An ignore rule silences issues of one kind on one page or on all pages matching
a pattern. Ignored issues stay recorded with `ignored: true`, but they don't
count, don't appear as tags and aren't in the default lists. See
[plan.md](plan.md#ignore-rules).

### Ignore rule object
```json
{
  "id": 3,
  "site_id": 4,
  "kind": "link_not_canonical",
  "path": null,
  "path_pattern": "^/kategorie/",
  "fingerprint": null,
  "note": "category links to articles are intended",
  "matching_issues": 212,
  "created_at": "2026-12-04T17:00:00Z"
}
```
Exactly one of `path` (one page) and `path_pattern` (regex on the page path) is
set. `fingerprint` narrows the rule to one occurrence, e.g. one link target.
`matching_issues` is the number of open issues the rule currently silences.

### `POST /sites/{site_id}/issues/{issue_id}/ignore`
A shortcut that creates a rule from an issue and returns it (`201`), so the
caller doesn't have to copy the kind and path by hand.

Body (optional):
```json
{ "scope": "page", "note": "…" }
```
- `scope: "page"` (default): this kind on this page, e.g. every
  `link_not_canonical` on `/produkte/`.
- `scope: "issue"`: only this occurrence (the rule gets the issue's fingerprint).

`409` for site-level issues, which have no page. Use `disabled_checks` for those.

The `kind` of a rule must be a kind of page issue from the list in
[plan.md](plan.md#first-set). `settings.disabled_checks` takes those and the
[site-level kinds](plan.md#site-level-issues). Anything else is a `422`.

### `GET /sites/{site_id}/ignore-rules`
Query: `kind`, `limit`, `offset`.

### `POST /sites/{site_id}/ignore-rules`
Body: `kind` and one of `path` / `path_pattern`; optional `fingerprint`, `note`.
Returns `201`. Matching open issues are marked ignored at once.

### `DELETE /sites/{site_id}/ignore-rules/{rule_id}`
`204`. The issues it silenced count again at once.

---

## DNS

The DNS records of a site's host and of its registrable domain are looked up
about once a day, and every change is kept. See
[plan.md](plan.md#10-dns-tracking) for the names and types.

### `GET /sites/{site_id}/dns`
The records the site has right now, in the usual list envelope:
```json
{
  "name": "example.org",
  "type": "TXT",
  "values": ["google-site-verification=…", "v=spf1 include:_spf.example.org -all"],
  "first_seen_at": "2026-12-10T09:00:00Z",
  "checked_at": "2026-12-12T09:00:04Z",
  "changed_at": "2026-12-11T09:00:03Z"
}
```
- One item per name and type that has a record: the host of the site first,
  then its registrable domain, then `_dmarc.` below it.
- `type` is one of `A`, `AAAA`, `CNAME`, `MX`, `NS`, `TXT`. `values` are
  sorted; an `MX` value is `10 mail.example.org`.
- `checked_at` is the last lookup that got an answer. `changed_at` is `null`
  while the values are those of the first lookup.
- The list is empty until the first lookup, which follows the creation of a
  site within seconds, and for a site whose host is an IP address.
- A site with `expect_noindex` (development or staging) is not tracked: its
  lists hold what was stored before, usually nothing.

### `GET /sites/{site_id}/dns/changes`
What changed, newest first:
```json
{
  "id": 12,
  "name": "example.org",
  "type": "TXT",
  "old_values": ["v=spf1 include:_spf.example.org -all"],
  "new_values": ["v=spf1 include:_spf.example.org include:mailer.example.net -all"],
  "added": ["v=spf1 include:_spf.example.org include:mailer.example.net -all"],
  "removed": ["v=spf1 include:_spf.example.org -all"],
  "changed_at": "2026-12-11T09:00:03Z"
}
```
`added` and `removed` are the difference between the two lists. A record that
appears has no `old_values`, one that goes no `new_values`. The first lookup
is the starting point and not a change.

Query: `name`, `type`, `limit`, `offset`.

### `POST /sites/{site_id}/dns/check`
Looks the records up again now instead of at their daily time. Returns `202`
without a body; the lookups take a few seconds. `409` for a site with
`expect_noindex`, whose records are not tracked.

---

## Report email

The daily report ([plan.md](plan.md#11-reports)) is set up in the
installation's configuration. These two endpoints are for finding out why
it does not arrive.

### `GET /report`
The settings as the running process has them.

```json
{
  "enabled": true,
  "problem": null,
  "sender": "nachtwache <nachtwache@example.org>",
  "recipients": ["ops@example.org"],
  "time": "8:00",
  "timezone": "Europe/Berlin",
  "next_report_at": "2026-12-19T07:00:00Z",
  "transport": "smtp",
  "sendmail": { "path": "/usr/sbin/sendmail", "exists": false },
  "smtp": {
    "host": "smtp.example.org",
    "port": 465,
    "tls": "tls",
    "username": "nachtwache",
    "password_length": 16
  }
}
```

- `enabled`: whether the report goes out by email. If not, `problem` says
  why: no sender, no recipient, or no way out.
- `transport`: `smtp` if a host is set, otherwise `sendmail`.
- `smtp.port` is the port that is used: the configured one, or the usual one
  of `smtp.tls`.
- The password is never returned. `password_length` is its number of
  characters, `null` if none is set: enough to see whether it arrived whole.

### `POST /report/test`
Sends a short test email from the sender to the recipients, the way the
report goes. No body. The answer waits for the delivery, up to about a
minute. It is `200` either way, because a failure is what the caller asks
about:

```json
{ "sent": false, "error": "the mail server did not take the email: …" }
```

`error` carries everything the mail server or `sendmail` said, and is `null`
when the email was handed over. That is no proof of arrival: a mail server
can accept an email and drop it later.

---

## Not planned yet

- Webhooks to the dashboard (pushing new issues instead of the dashboard
  asking; not needed while sites are crawled once a day)
- Scan history per page (a log of past scans for trends and flapping; issues
  already carry first seen, last seen and resolved times)
- Importing sites from Uptime Kuma (see the open questions in plan.md)

Uptime is deliberately not part of this API. Uptime Kuma covers it.
