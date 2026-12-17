# nachtwache

A self-hosted crawler that watches websites (mostly TYPO3 and WordPress) for
problems and serves the results through a JSON API.

It crawls each site from front to end in full crawls, about one a day, at the
site's own rate (pages per minute, 10 by default), and runs each response
through a set of
checkers: HTTP errors, `noindex`, TYPO3 "Oops, an error occurred!", `t3://`
links, PHP and WordPress error output, broken links, and more.

Next to the crawl it looks up the DNS records of each site's host and
registrable domain once a day and keeps a history of their changes.

**Status:** milestones 1 to 5 of 6 are implemented (`docs/plan.md` §8):
config, database schema, API foundation (auth, errors, pagination), site
endpoints, the crawl loop (fetching, link discovery, sources and scrapping,
scheduling, retries and throttling) with the page endpoints, the checkers
with issues, tags and ignore rules, robots.txt, sitemaps and site-level
issues, and the admin frontend in `ui/`. DNS tracking (`docs/plan.md` §10)
and the daily report by email (`docs/plan.md` §11) are implemented as well.
The container image and its GitHub
workflow exist (`docs/deployment.md`). Not yet: pruning of resolved issues.
The design lives in `docs/` and should be read before writing code.

## Docs

| File                                     | Contents                                                        |
|------------------------------------------|-----------------------------------------------------------------|
| [docs/plan.md](docs/plan.md)             | Concepts, crawling and scheduling, checkers, data model (SQL), source layout, milestones |
| [docs/api.md](docs/api.md)               | Endpoints, the common list envelope, ignore rules               |
| [docs/frontend.md](docs/frontend.md)     | The small static admin frontend and how it is hosted            |
| [docs/deployment.md](docs/deployment.md) | Container image, GitHub workflow, configuration by environment  |

When a design decision changes, update the matching doc in the same change.

## Key design points

- **Site = origin.** A site is bound to scheme + host + port. Only that origin is crawled.
- **Full crawls.** A crawl starts from the always-scan pages and the
  sitemaps and follows the links; it ends when every page it reached has been
  scanned, however long that takes. The page list is its result, not its plan:
  what it finds is compared with what is known as it comes in, and what it did
  not reach is deleted at its end. The next crawl begins a day after this one
  began.
- **One source per page.** Every page remembers the one page (or sitemap)
  that reached it first in the current crawl.
- **No daily batch.** Each site has its own worker. Temporary faults (429,
  5xx, timeouts) are retried and slow the site down before they become issues.
- **DNS tracking** is apart from the crawl: a task of its own (`dns::run`)
  that stores what it finds through `dns::store`. Changes are history, not
  issues.
- **Reports** collect what gets worse where it happens (a new error or
  warning, a page gone, a DNS change) and are closed once a day, with each
  site's numbers at that moment, into one email for all sites
  (`report::run`, `report::close`). It goes out every day.
- **Checkers** get the fetched and once-parsed page and emit findings. Findings
  become issues that open and resolve by themselves.
- **Tags** are the kinds of a page's open issues. **Ignore rules** silence
  issues that are intended.
- **States are derived** from stored columns, not written step by step.
- **Pure API.** The existing dashboard only reads (`GET`). Writes come from the
  admin frontend or curl. Uptime is not in scope; Uptime Kuma does that.
- **Every list endpoint** uses the same paginated envelope with `links`.

Keep it simple. Earlier, heavier ideas (baselines, an events log, crawl runs, a
table of all links, uptime probes) were dropped on purpose.

## Stack

Rust (edition 2024), `tokio`, `axum`, `reqwest` (rustls), `sqlx` with SQLite,
`scraper`, `lettre`. One binary, one SQLite file in `var/`.

## Working in this repo

- Commit directly on `master`. No feature branches.
- `var/` holds runtime data and is ignored by git.
- The checkout is shared between Windows (RustRover) and WSL. When running
  cargo from WSL, set `CARGO_TARGET_DIR` to a directory outside the repo
  (e.g. `~/.cache/nachtwache-target`) so Linux artifacts don't mix into the
  Windows `target/`.
- Checks before a change is done: `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings`, `cargo test`.

## Code layout rules

- `src/lib.rs` holds the modules; `src/main.rs` only wires them up.
- `api/` handlers contain no SQL. They validate input, call `db/` functions and
  map rows to their own response types.
- `db/` returns row structs (`#[derive(sqlx::FromRow)]`, queried with
  `query_as`) and knows nothing about HTTP. Queries are runtime-checked, so no
  database is needed at build time.
- Domain logic that is neither (origin, site settings, crawler, checkers,
  issues, DNS tracking, reports) lives in its own top-level modules with unit tests next to it.
- A checker is a pure function in `checks/` over the `PageContext`, listed in
  `checks::CHECKERS`. A new kind of issue also goes into `issues::kind`, the
  table in `docs/plan.md` §4 and, if its details matter, `docs/api.md`.
- `issues::sync` is the only place that opens and resolves issues. Whoever
  changes issues refreshes the counters on the pages they touched
  (`db::issues::refresh_page_counters`).
- What goes into a report is noted with `db::reports::add_entry` in the
  transaction that makes the change. The text of the email is a pure
  function (`report::text::render`) with its tests next to it.
- Every list endpoint takes the `ListQuery` extractor and returns
  `query.envelope(items, total)`.
- API tests go through the router in `tests/`, one file per API area, using
  `tests/common`.
- `crawl/` keeps decisions (throttling, URL rules, what a response means) in
  pure functions with unit tests, apart from the I/O. `crawl::worker::scan_next`
  scans one page without pacing; crawl tests call it directly against the local
  test website in `tests/common/fixture_site.rs`, so they need no waiting.
- After a handler changes sites or pages, it calls `state.crawler.wake()`.
- `ui/` is plain HTML, CSS and ES modules without a build step. It builds the
  DOM with `h()` from `ui/js/util.js` and never from HTML strings, shows every
  list with `pagedTable` from `ui/js/list.js`, and only uses the public API.
  To try it: `static_dir = "ui"` and a `ui/config.json` (see `docs/frontend.md` §6).
