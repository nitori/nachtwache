# nachtwache

A self-hosted crawler that watches websites (mostly TYPO3 and WordPress) for
problems and serves the results through a JSON API.

It crawls each site from front to end, re-scans every page about once a day at
one request per site every 30–60 s, and runs each response through a set of
checkers: HTTP errors, `noindex`, TYPO3 "Oops, an error occurred!", `t3://`
links, PHP and WordPress error output, broken links, and more.

**Status:** planning. `src/main.rs` is still the `cargo new` stub. The design
lives in `docs/` and should be read before writing code.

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
- **One source per page.** Every page remembers the one page (or sitemap) it
  was found on. When that source is scanned and no longer links to it, the page
  is deleted together with everything found through it.
- **No daily batch.** Each page has a `next_scan_at`; each site has its own
  worker. Temporary faults (429, 5xx, timeouts) are retried and slow the site
  down before they become issues.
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
`scraper`. One binary, one SQLite file in `var/`.

## Working in this repo

- Commit directly on `master`. No feature branches.
- `var/` holds runtime data and is ignored by git.
