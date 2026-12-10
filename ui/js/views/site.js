// One site: its state and controls on top, its tabs below.

import { api } from '../api.js';
import { badge, button, clip, duration, fill, h, run, time } from '../util.js';
import { dnsTab } from './dns.js';
import { ignoreRulesTab } from './ignore-rules.js';
import { issuesTab, issueSummary } from './issues.js';
import { pageDetail } from './page.js';
import { pagesTab } from './pages.js';
import { settingsTab } from './settings.js';
import { count } from './sites.js';

const TABS = [
  ['pages', 'Pages'],
  ['issues', 'Issues'],
  ['dns', 'DNS'],
  ['ignore-rules', 'Ignore rules'],
  ['settings', 'Settings'],
];

/** How often the header is loaded again while the site is busy. */
const REFRESH_MS = 10_000;
/** An idle or stopped site is looked at every this many times only. */
const IDLE_EVERY = 6;

export async function siteView(context, id, tab, pageId) {
  let site = await api.get(`/sites/${id}`);
  const header = h('div', { class: 'card' });
  const siteIssues = h('div');

  /** Loads the site again and redraws what shows its state. */
  async function refresh() {
    site = await api.get(`/sites/${id}`);
    drawHeader();
    await drawSiteIssues();
  }

  /** Runs a crawl control and shows the site it returns. */
  const control = (action, body, done) =>
    run(async () => {
      site = await api.post(`/sites/${id}/${action}`, body);
      drawHeader();
    }, done);

  function forget() {
    const sure = confirm(
      `Forget all ${site.crawl.pages_total} pages and all issues of ${site.origin} and discover the site from scratch?`,
    );
    if (sure) control('rescan', { forget_pages: true }, 'All pages forgotten. The site is crawled from the start.');
  }

  function drawHeader() {
    const crawl = site.crawl;
    fill(
      header,
      h(
        'div',
        { class: 'head' },
        h(
          'div',
          null,
          h('h1', null, site.name, ' ', badge(site.state, `state-${site.state}`)),
          h('a', { href: site.origin, target: '_blank', rel: 'noopener noreferrer' }, site.origin),
          site.expect_noindex && [' ', badge('noindex expected', 'tag')],
        ),
        h(
          'div',
          { class: 'actions' },
          site.state === 'stopped'
            ? button('Start', () => control('start', undefined, 'Started.'), 'primary')
            : button('Stop', () => control('stop', undefined, 'Stopped.')),
          button('Rescan', () => control('rescan', undefined, 'A new crawl has begun.')),
          button('Forget all pages…', forget, 'danger'),
        ),
      ),
      h(
        'dl',
        { class: 'facts' },
        fact('Pages', crawl.pages_total),
        // PDFs and other downloads: checked for being there, not listed.
        crawl.files > 0 && fact('Linked files', crawl.files),
        fact('Queued', crawl.pages_queued),
        // Never scanned yet.
        fact('New', crawl.pages_new),
        fact('Retrying', crawl.pages_retrying),
        fact('Errors', count(site.issues.errors, 'error')),
        fact('Warnings', count(site.issues.warnings, 'warning')),
        fact('Fetching', crawl.current_page ? clip(h('code', null, crawl.current_page)) : '–'),
        fact('Last scan', time(crawl.last_scan_at)),
        // One full crawl after the other: the running one, the last one, the next one.
        crawl.started_at && !crawl.finished_at && fact('Crawl running since', time(crawl.started_at)),
        fact('Last crawl took', lastCrawl(crawl)),
        crawl.finished_at && fact('Last crawl ended', time(crawl.finished_at)),
        crawl.next_crawl_at && fact('Next crawl', time(crawl.next_crawl_at)),
        fact('Pages per minute', rate(site)),
        crawl.throttled_until && fact('Backing off until', time(crawl.throttled_until)),
      ),
    );
  }

  /** Issues about the site as a whole have no page to show them on. */
  async function drawSiteIssues() {
    const { items, total } = await api.get(`/sites/${id}/issues`, { scope: 'site', limit: 20 });
    fill(
      siteIssues,
      items.length > 0 &&
        h(
          'div',
          { class: 'card' },
          h('h2', null, 'About the site as a whole'),
          h('ul', { class: 'plain' }, items.map((issue) => h('li', null, issueSummary(issue)))),
          total > items.length &&
            h('a', { href: `#/sites/${id}/issues` }, `All ${total} in the issues tab`),
        ),
    );
  }

  drawHeader();
  await drawSiteIssues();

  // Often while the site is busy, once a minute otherwise.
  let ticks = 0;
  const timer = setInterval(() => {
    ticks += 1;
    const busy = ['crawling', 'throttled'].includes(site.state);
    if (document.hidden || !(busy || ticks % IDLE_EVERY === 0)) return;
    refresh().catch(() => {});
  }, REFRESH_MS);
  context.onLeave(() => clearInterval(timer));

  const content = pageId
    ? await pageDetail(site, pageId, refresh)
    : await {
        pages: () => pagesTab(site),
        issues: () => issuesTab(site, refresh),
        dns: () => dnsTab(site),
        'ignore-rules': () => ignoreRulesTab(site, refresh),
        settings: () => settingsTab(site),
      }[tab]();

  return h(
    'section',
    null,
    h('p', { class: 'crumbs' }, h('a', { href: '#/sites' }, 'Sites'), ' / ', site.name),
    header,
    siteIssues,
    h(
      'nav',
      { class: 'tabs' },
      TABS.map(([name, label]) =>
        h('a', { href: `#/sites/${id}/${name}`, class: name === tab ? 'active' : '' }, label),
      ),
    ),
    content,
  );
}

/** The rate the site is crawled at, and the one it is set to if it is slowed down. */
function rate(site) {
  const now = site.crawl.pages_per_minute;
  const set = site.settings.pages_per_minute;
  // Slowed down, the rate can drop below one page a minute.
  const shown = Number(now.toFixed(now < 10 ? 1 : 0));
  return now < set ? `${shown} (slowed down from ${set})` : `${shown}`;
}

/** How long the last finished crawl took and how many pages it left. */
function lastCrawl(crawl) {
  if (crawl.last_duration_s == null) return duration(null);
  return `${duration(crawl.last_duration_s)} for ${crawl.last_pages} ${crawl.last_pages === 1 ? 'page' : 'pages'}`;
}

function fact(label, value) {
  return h('div', null, h('dt', null, label), h('dd', null, value));
}
