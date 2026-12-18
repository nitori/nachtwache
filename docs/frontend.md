# nachtwache — Admin Frontend Plan

Status: implemented in `ui/`; the hosting (§2, §3) is not set up yet.
Related: [plan.md](plan.md), [api.md](api.md).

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
Apache serves and don't help here. nachtwache has a config setting for it
(`NACHTWACHE_CORS_ORIGINS` in the environment):

```toml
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
- Table: name, origin, state, pages, queued pages, errors, warnings, last scan,
  how long the last crawl took.
- Filter by state and "has issues", search by name or origin.
- "Add site" form: URL (reduced to its origin, shown as a preview), name,
  `expect_noindex`.
- Uses `GET /sites`, `POST /sites`.

### All issues (`#/issues`)
- The issue table of the issues tab, across all sites, with a site column.
- Uses `GET /issues`.

### Report email (`#/report`)
- The settings of the daily report as the server has them: sender,
  recipients, time, the next report, and the way out (SMTP host, port,
  encryption, user name, the length of the password; or the `sendmail` path
  and whether it is there). Read-only: they belong to the installation.
- Button **Send test email**; a failure is shown with what the mail server
  said.
- Uses `GET /report`, `POST /report/test`.

### Site (`#/sites/{id}`)
- Header: state, current page, queued and new pages, the crawl rate, how long
  the last crawl took and for how many pages, when the next one begins, throttling,
  and the number of linked files (PDFs, downloads). Those are not listed as
  pages; only the list of what was found through one page shows them.
- Buttons: **Start**, **Stop**, **Rescan** (with a separate, confirmed
  "forget all pages and start over").
- Site-level issues, if any.
- Tabs: Pages, Issues, DNS, Ignore rules, Settings.
- Refreshes its header every 10 s while the site is `crawling`
  or `throttled`,
  and once a minute otherwise.

### Pages tab (`#/sites/{id}/pages`)
- Tag bar from `GET /sites/{id}/tags` with counts; clicking a tag filters.
- Toggle "only pages with issues" (on by default).
- Table: path, state, status, tags, last scanned. Search by path. A tag
  shows a count when the page has several issues of that kind ("broken_link ×2").
- Button **Rescan listed**: scans every page the current filters match again
  (all of them, not only the ones on screen), after a confirmation that names
  the number.
- Uses `GET /sites/{id}/pages`, `POST /sites/{id}/pages/rescan`.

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
  The second is only offered for kinds a page can have several issues of
  (the link kinds and `custom_pattern`). Site-level issues have no button;
  they are switched off in the settings.
- Uses `GET /sites/{id}/issues`, `POST …/ignore`, `GET /kinds` for the filter.

### DNS tab (`#/sites/{id}/dns`)
- Table of the records the site has now: name, type, values, when they last
  changed, when they were last looked up.
- Below it the history of changes, newest first: when, name, type, the values
  that went and the values that came.
- Button **Look up now**.
- For a development or staging site only a note that DNS is not tracked.
- Uses `GET /sites/{id}/dns`, `GET …/dns/changes`, `POST …/dns/check`.

### Ignore rules tab (`#/sites/{id}/ignore-rules`)
- Table: kind, path or pattern, note, number of issues it silences, **Delete**.
- Form to add a rule by pattern (e.g. `link_not_canonical` on `^/kategorie/`).
- Uses `GET` / `POST` / `DELETE /sites/{id}/ignore-rules`.

### Settings tab (`#/sites/{id}/settings`)
- Name, `expect_noindex`, `always_scan` paths, the crawl rate in pages per minute, `max_pages`,
  exclude patterns, pagination wrappers, ignored query parameters, the parameters that are no
  difference to a canonical URL, error patterns, disabled checks,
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
    │   ├── report.js
    │   └── settings.js
    └── util.js          # date formatting, escaping, small DOM helpers
```

`list.js` is the counterpart to the API's common list envelope: one component
renders every table and pages through it with the `links` object, so no view
has paging code of its own. Every table also loads the page it shows again
once a minute, keeping filters and position. It skips that while the browser
tab is hidden, while details in a row are open, and while a button in it has
the focus.

Rules the code keeps:
- The DOM is built from nodes and text (`h()` in `util.js`). No view writes
  HTML strings, so nothing a crawled site sends (titles, paths, messages) can
  become markup.
- A view is a function that returns a node. `site.js` draws the header and
  the tabs and puts the tab's or the page's view below.
- Kinds of issues come from `GET /kinds`, not from a list in the frontend.
- Actions report through one helper (`run()`): a short message on success,
  the API's message and field errors on failure.

`ui/config.example.json` is in the repository; the real `config.json` is
ignored by git.
On the Rust side the frontend added the CORS layer with `cors_origins`,
`static_dir` and `GET /kinds`.

## 6. Local development

nachtwache serves the `ui/` directory itself when a dev-only setting is present:

```toml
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

## 7. Open questions

- **Path routing in mStudio**: to be confirmed that one domain can send `/api`
  to the container and the rest to the static app, and that the `/api` prefix
  is passed on unchanged (nachtwache expects `/api/v1/…`). If the prefix is
  stripped, nachtwache needs a setting for its base path.
- **Public API**: with this setup the API is on the internet. Is that
  acceptable with bearer tokens alone, or should failed logins be rate-limited?
- **Uptime Kuma import**: if sites come from Kuma (see plan.md), the add-site
  form matters less, and the site list should show which sites were imported.
