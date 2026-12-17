# nachtwache

A self-hosted crawler that watches websites for problems and serves what it
finds through a JSON API. It is made for keeping an eye on a few dozen sites,
mostly TYPO3 and WordPress, without looking at each one by hand.

> **Mostly written by AI.** Nearly all of the code, tests and documentation in
> this repository was written by an AI coding assistant (Claude), directed and
> reviewed by a human. It works for its author's purposes, but read it with
> that in mind before you rely on it.

## What it does

- **Crawls each site completely**, following links from the start page and
  reading `robots.txt` and the sitemaps. A site is one origin (scheme, host
  and port); other origins are not crawled.
- **Crawls it again about once a day**, without a nightly batch: each site
  has its own rhythm and its own rate. Pages a crawl no longer reaches are
  dropped, and each site says how long its last crawl took.
- **Checks every response** and turns what it finds into issues, which open
  and resolve by themselves:
  - HTTP errors, failed requests, redirects
  - broken links, links to redirects
  - `noindex` where it is not expected (or missing where it is)
  - TYPO3: "Oops, an error occurred!", `t3://` links in the output, exception pages
  - WordPress: critical errors, database errors
  - PHP error output, empty pages, very large pages
  - text patterns of your own, per site
- **Is polite.** Each site has its own rate, 10 pages per minute by default.
  Temporary faults (429, 5xx, timeouts) are retried and slow
  the site down before they become issues.
- **Tracks DNS records.** The `A`, `AAAA`, `CNAME`, `MX`, `NS` and `TXT`
  records of each site's host and of its registrable domain, and the DMARC
  record, are looked up once a day. Every change is kept, so a lost SPF record
  or a moved address can be traced. Development and staging sites are left out.
- **Lets you silence what is intended** with ignore rules per site.
- **Sends one email a day** for all sites, if you configure a sender and a
  recipient: what got worse since the last one (new errors and warnings,
  pages that are gone, changed DNS records) and the open errors and warnings
  of each site. It comes every day, also when nothing is new.

Uptime monitoring is not in scope.

## Running it

It is one binary with one SQLite file. The only required setting is at least
one API token of 16 characters or more.

With Docker:

```sh
docker build -t nachtwache .
docker run -d --name nachtwache -p 8000:8000 \
    -v nachtwache-var:/app/var \
    -e NACHTWACHE_API_TOKENS=<a long random token> \
    nachtwache
```

The volume `/app/var` holds the database and has to be persistent. Run one
instance only: the crawler lives inside the process.

From source, with a current stable Rust toolchain:

```sh
cp nachtwache.example.toml nachtwache.toml   # set api_tokens
cargo run --release
```

Every setting in `nachtwache.example.toml` can also be given as an environment
variable with the prefix `NACHTWACHE_`.

## Using it

Everything goes through the API under `/api/v1`, with the token as a bearer
token:

```sh
# add a site; crawling starts at once
curl -H 'Authorization: Bearer <token>' -H 'Content-Type: application/json' \
    -d '{"url": "https://www.example.org"}' http://localhost:8000/api/v1/sites

# its open issues
curl -H 'Authorization: Bearer <token>' http://localhost:8000/api/v1/sites/1/issues
```

There is also a small admin frontend in `ui/`: plain HTML, CSS and JavaScript
without a build step. To try it locally, set `static_dir = "ui"` in
`nachtwache.toml`, copy `ui/config.example.json` to `ui/config.json`, put your
token in and open the server's address in a browser. It is not part of the
container image; see [docs/frontend.md](docs/frontend.md) for hosting it.

## Documentation

| File                                     | Contents                                             |
|------------------------------------------|------------------------------------------------------|
| [docs/plan.md](docs/plan.md)             | Concepts, crawling and scheduling, checkers, data model |
| [docs/api.md](docs/api.md)               | The API: endpoints, lists, ignore rules              |
| [docs/frontend.md](docs/frontend.md)     | The admin frontend and how it is hosted              |
| [docs/deployment.md](docs/deployment.md) | Container image, GitHub workflow, configuration      |

## Development

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

The tests need no network and no database: they crawl a small website that
runs inside the test process.

## License

GPL 3 or later, see [LICENSE](LICENSE).
