# nachtwache — Admin Frontend Plan

Status: draft. Related: [plan.md](plan.md), [api.md](api.md).

## 1. Purpose

The existing dashboard is read-only and only uses the `GET` endpoints. The
admin frontend is the place for everything that changes something:

- adding, editing and deleting sites
- start, stop and rescan
- ignoring issues and managing ignore rules
- re-scanning a single page after a fix

It also shows pages and issues, because you need to see an issue to ignore it.
It is not meant to replace the dashboard, and it stays small.

## 2. Approach

- **Static files, no build step.** Plain HTML, CSS and JavaScript (ES modules).
  No framework, no npm, no bundler. The files in the repository are the files
  that are served.
- **Hosted as a static-files app** (Apache) in mittwald mStudio, not by
  nachtwache. Deploying means copying the `ui/` directory. nachtwache stays a
  pure API in its container.
- **Only the public API.** The frontend calls `/api/v1` like any other client.
  There are no private endpoints for it, so everything it can do is also
  possible with curl.
- **One domain for both**, split by path in mStudio's domain settings:
  `/api` goes to the nachtwache container, everything else to the static app.
  The frontend then calls the API with a relative URL (`/api/v1/…`), HTTPS is
  handled by the platform, and no CORS is needed. This routing is assumed, not
  yet confirmed (see the open questions).

## 3. Authentication

```
https://nachtwache.example.org/        ──▶ static app (Apache, basic auth): UI files + config.json
https://nachtwache.example.org/api/…   ──▶ nachtwache container (bearer token)
```

- The static app is protected with basic auth through `.htaccess`. The browser
  shows its own password prompt; the frontend has no login code.
- The `.htaccess` does not apply to `/api`, because those requests never reach
  Apache. The API is reachable from the internet and protected only by its
  bearer token, so the tokens must be long random values.
- The static app contains a `config.json` that is not in the repository:
  ```json
  { "api": "/api/v1", "token": "…" }
  ```
  The frontend loads it on start and uses the token for its API calls. Since
  the file sits behind basic auth, only logged-in users can get the token.
- Basic auth protects the files only. **The API is protected by its bearer
  token**, as for every other client. Anyone who can log in to the frontend
  effectively holds that token, so it should be a token of its own (the config
  accepts several) that can be replaced without touching the dashboard.

- The browser sends the basic-auth credentials along to `/api` as well (same
  domain), in the same `Authorization` header the bearer token needs. The
  frontend sets the header explicitly on every call, which overrides them.

### Fallback: API on a different domain
Only needed if the path routing turns out not to be possible. The CORS headers
then have to come from **nachtwache**, because the browser checks them on the
API's responses. Headers set in Apache's `.htaccess` only apply to the files
Apache serves and don't help here. nachtwache gets a config setting:

```toml
[server]
cors_origins = ["https://admin.example.org"]
```

For these origins it answers preflight (`OPTIONS`) requests and allows the
`Authorization` and `Content-Type` headers and the methods `GET`, `POST`,
`PATCH`, `DELETE` (`tower-http` `CorsLayer`). No cookies or browser credentials
are involved, so there is no CSRF exposure. `config.json` then holds the full
API URL, and the API domain needs HTTPS of its own.

## 4. Views

Routing uses the URL hash (`#/sites/4/pages`), so no server-side routing is needed.

### Sites (`#/sites`)
- Table: name, origin, state, pages, errors, warnings, last scan.
- Filter by state and "has issues", search by name or origin.
- "Add site" form: URL (reduced to its origin, shown as a preview), name,
  `expect_noindex`.
- Uses `GET /sites`, `POST /sites`.

### Site (`#/sites/{id}`)
- Header: state, current page, queued pages, next due time, throttling.
- Buttons: **Start**, **Stop**, **Rescan** (with a separate, confirmed
  "forget all pages and start over").
- Site-level issues, if any.
- Tabs: Pages, Issues, Ignore rules, Settings.
- Refreshes its header every 10 s while the site is `crawling` or `throttled`.

### Pages tab (`#/sites/{id}/pages`)
- Tag bar from `GET /sites/{id}/tags` with counts; clicking a tag filters.
- Toggle "only pages with issues" (on by default).
- Table: path, state, status, tags, last scanned. Search by path.
- Uses `GET /sites/{id}/pages`.

### Page (`#/sites/{id}/pages/{page_id}`)
- Last result: status, redirect target, title, indexable, in sitemap, response time.
- Where it was found (link to the source page) and the pages found through it.
- Its issues, each with an **Ignore** button.
- Button: **Scan again now**.
- Uses `GET /sites/{id}/pages/{page_id}`, `GET /sites/{id}/issues?page_id=…`,
  `POST …/rescan`, `POST …/issues/{issue_id}/ignore`.

### Issues tab (`#/sites/{id}/issues`)
- Filter by severity, kind, open/resolved, and "show ignored".
- Table: severity, kind, page, message, first seen.
- **Ignore** per row with a choice: "this kind on this page" or "only this one".
- Uses `GET /sites/{id}/issues`, `POST …/ignore`.

### Ignore rules tab (`#/sites/{id}/ignore-rules`)
- Table: kind, path or pattern, note, number of issues it silences, **Delete**.
- Form to add a rule by pattern (e.g. `link_not_canonical` on `^/kategorie/`).
- Uses `GET` / `POST` / `DELETE /sites/{id}/ignore-rules`.

### Settings tab (`#/sites/{id}/settings`)
- Name, `expect_noindex`, `always_scan` paths, intervals, `max_pages`,
  exclude patterns, ignored query parameters, error patterns, disabled checks,
  notification emails.
- **Delete site**, with confirmation by typing the origin.
- Uses `PATCH /sites/{id}`, `DELETE /sites/{id}`.

## 5. Structure

```
ui/
├── index.html
├── style.css
└── js/
    ├── main.js          # hash router, loads config.json
    ├── api.js           # fetch wrapper: base URL, token, JSON, error handling
    ├── list.js          # shared paginated table: follows links.next / links.prev
    ├── views/
    │   ├── sites.js
    │   ├── site.js
    │   ├── pages.js
    │   ├── page.js
    │   ├── issues.js
    │   ├── ignore-rules.js
    │   └── settings.js
    └── util.js          # date formatting, escaping, small DOM helpers
```

`list.js` is the counterpart to the API's common list envelope: one component
renders every table and pages through it with the `links` object, so no view
has paging code of its own.

`ui/config.example.json` is in the repository; the real `config.json` is not.
On the Rust side this only adds the CORS layer and the `cors_origins` setting.

## 6. Local development

nachtwache serves the `ui/` directory itself when a dev-only setting is present:

```toml
[server]
bind = "127.0.0.1:8080"
static_dir = "ui"           # development only; unset in production
```

- The frontend is at `http://localhost:8080/` and the API at
  `http://localhost:8080/api/v1`: one origin, as in production, so the same
  relative API path works and no CORS is needed.
- Plain HTTP is fine, because browsers treat `localhost` as a secure context.
- Files are read from disk on every request, so editing and reloading is enough.
- `ui/config.json` for development holds `{ "api": "/api/v1", "token": "<dev token>" }`.
- There is no basic auth locally.

`*.ddev.site` names resolve to `127.0.0.1` and would work as hostnames, but
HTTPS for them comes from ddev's router, which only serves ddev projects. It
isn't needed for this setup.

## 7. When

After milestone 3 of [plan.md](plan.md#8-milestones) (checkers and issues), as
its own milestone. Until then the write endpoints are used with curl. The site
list and the add-site form could come earlier, right after milestone 1, if
adding sites by hand becomes tedious.

## 8. Open questions

- **Path routing in mStudio**: to be confirmed that one domain can send `/api`
  to the container and the rest to the static app, and that the `/api` prefix
  is passed on unchanged (nachtwache expects `/api/v1/…`). If the prefix is
  stripped, nachtwache needs a setting for its base path.
- **Public API**: with this setup the API is on the internet. Is that
  acceptable with bearer tokens alone, or should failed logins be rate-limited?
- **Uptime Kuma import**: if sites come from Kuma (see plan.md), the add-site
  form matters less, and the site list should show which sites were imported.
