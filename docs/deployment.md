# nachtwache — Container Image and Deployment Plan

Status: implemented (`Dockerfile`, `docker-entrypoint.sh`, `.dockerignore`,
`.github/workflows/docker.yml`). Related: [plan.md](plan.md), [frontend.md](frontend.md).

The setup has three parts: a multi-stage `Dockerfile`, a
`docker-entrypoint.sh` that fixes the data directory's ownership, and a GitHub
workflow that pushes the image to `ghcr.io`.

## 1. GitHub workflow

`.github/workflows/docker.yml`:

- Runs on pushes to `master` that change what goes into the image (the
  sources, the migrations, the manifest, the Docker files, the workflow), on
  `v*` tags, and manually. Changes to `ui/`, `docs/` or `tests/` build nothing.
- Builds with buildx and pushes to `ghcr.io/<owner>/nachtwache`
  (`docker/login-action`, `docker/metadata-action`, `docker/build-push-action`).
- Tags: `latest` (default branch), `sha-<short>`, and the version for `v*` tags.
- Layer cache through `type=gha`.
- Permissions: `contents: read`, `packages: write`.

The actions are pinned to their major versions (`actions/checkout@v7`, …).

## 2. Dockerfile

A builder stage, then a slim runtime stage on the same Debian release, a user
with uid 1000, `/app/var` as volume, port 8000.

```dockerfile
FROM rust:1-slim-trixie AS chef
RUN cargo install cargo-chef --locked
WORKDIR /build

FROM chef AS planner
COPY Cargo.toml Cargo.lock ./
COPY src/ src/
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
# Dependencies first so this layer survives source changes.
COPY --from=planner /build/recipe.json recipe.json
RUN cargo chef cook --release --locked --recipe-path recipe.json
COPY Cargo.toml Cargo.lock ./
COPY src/ src/
COPY migrations/ migrations/
RUN cargo build --release --locked


FROM debian:trixie-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
RUN useradd --uid 1000 --create-home nachtwache
WORKDIR /app
COPY --from=builder /build/target/release/nachtwache /usr/local/bin/nachtwache
RUN mkdir -p /app/var && chown nachtwache:nachtwache /app/var
# The executable bit set here, as git checkouts on Windows may lose it.
COPY --chmod=0755 docker-entrypoint.sh /usr/local/bin/docker-entrypoint

ENV NACHTWACHE_VAR_DIR=/app/var \
    PORT=8000

# Starts as root only to make the data dir writable for `nachtwache`, then runs everything as that user.
ENTRYPOINT ["docker-entrypoint"]
VOLUME /app/var
EXPOSE 8000
CMD ["nachtwache"]
```

Notes:

| Topic            | Choice                                                                     |
|------------------|----------------------------------------------------------------------------|
| Dependency layer | `cargo-chef` builds the dependencies in their own layer, so it survives source changes. A cache mount would not help in CI, because the `gha` cache stores layers, not mounts. |
| Runtime image    | `debian:trixie-slim` with one binary.                                      |
| System packages  | `ca-certificates` only. SQLite is compiled into the binary, TLS is rustls. |
| Migrations       | Embedded in the binary and applied on start, so the command is just `nachtwache`. |
| Frontend         | Not in the image; the static files are deployed separately ([frontend.md](frontend.md)). |

`sqlx` must not need a database at build time. Either its queries are checked
at runtime only, or the offline query data (`.sqlx/`) is committed and copied
into the build.

## 3. Entrypoint and `.dockerignore`

Bind mounts keep the host's ownership (often root), so the data directory may
not be writable for the app user. `docker-entrypoint.sh` handles that: started
as root, it creates `$NACHTWACHE_VAR_DIR`, hands files that don't belong to the
app user over to it, and drops privileges with `setpriv`. Started with
`--user`, it changes nothing.

`.dockerignore`:

```
.git
.github
.idea
.claude
.env*
nachtwache.toml
target
var
docs
ui
tests
*.md
Dockerfile
```

`.gitattributes` keeps `*.sh` on LF line endings, so a checkout on Windows
does not break the entrypoint.

To try the image locally:

```sh
docker build -t nachtwache .
docker run --rm -p 8000:8000 -v nachtwache-var:/app/var \
    -e NACHTWACHE_API_TOKENS=<token> nachtwache
```

## 4. Configuration in the container

A container platform makes environment variables easier to set than a mounted
file. This changes
the configuration plan in [plan.md](plan.md#6-configuration):

- Every setting can be given as an environment variable
  (`NACHTWACHE_API_TOKENS`, `NACHTWACHE_REPORT_TIME`, …).
- `nachtwache.toml` stays optional, for local development. Environment
  variables win over the file. A variable that is set to nothing counts as
  not set.
- `NACHTWACHE_VAR_DIR` is the data directory; the database is
  `$NACHTWACHE_VAR_DIR/nachtwache.sqlite`.
- The server binds to `0.0.0.0:$PORT` in the container.
- The daily report by email ([plan.md](plan.md#11-reports)):

  | Variable                       | Example                                |
  |--------------------------------|----------------------------------------|
  | `NACHTWACHE_REPORT_SENDER`     | `nachtwache <nachtwache@example.org>`  |
  | `NACHTWACHE_REPORT_RECIPIENTS` | `ops@example.org,dev@example.org`      |
  | `NACHTWACHE_REPORT_TIME`       | `8:00` (default `07:00`)               |
  | `NACHTWACHE_REPORT_TIMEZONE`   | `Europe/Berlin` (the default)          |
  | `NACHTWACHE_SENDMAIL_PATH`     | default `/usr/sbin/sendmail`           |
  | `NACHTWACHE_SMTP_HOST`         | optional: `smtp.example.org`, used instead of sendmail |
  | `NACHTWACHE_SMTP_PORT`         | default: the usual port of the TLS mode |
  | `NACHTWACHE_SMTP_USERNAME`, `NACHTWACHE_SMTP_PASSWORD` | without a user name: no login |
  | `NACHTWACHE_SMTP_TLS`          | `starttls` (default, 587), `tls` (465), `none` (25) |

  Without a sender or without a recipient no email goes out. With both, the
  email is handed to `sendmail`, or sent through `NACHTWACHE_SMTP_HOST` if
  that is set. The image contains no `sendmail`: in the container either set
  the SMTP variables, or install a sendmail (e.g. `msmtp-mta`) in an image
  of your own. A wrong address, or neither a sendmail nor an SMTP host,
  stops the start with a message. The time zone database is compiled into
  the binary, so the image needs no `tzdata`.

## 5. Running it

- **Volume**: `/app/var` must be persistent. It holds the SQLite database and
  with it all sites, pages, issues and ignore rules.
- **One instance only.** The crawler runs inside the process, so two containers
  on the same database would crawl everything twice.
- **Health check**: `GET /api/v1/health`.
- **Routing**: the domain's `/api` path points to the container's port 8000
  ([frontend.md](frontend.md#3-authentication)).
- **Outgoing traffic**: the container needs to reach the crawled sites and, if
  the report email goes through SMTP, the mail server.

## 6. Open questions

- **Stopping**: on `SIGTERM` nachtwache should finish or abort the requests in
  flight and close the database cleanly. Is the platform's stop timeout long
  enough for a 30 s request timeout, or should in-flight requests be aborted at once?
- **Deploying the static frontend**: copied by hand, or by a second workflow job?
