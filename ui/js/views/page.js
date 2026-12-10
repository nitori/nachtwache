// One page: its last result, where it was found, what was found through it,
// and its issues.

import { api } from '../api.js';
import { pagedTable } from '../list.js';
import { badge, button, clip, fill, h, run, tag, time } from '../util.js';
import { issueColumns } from './issues.js';
import { pageColumns, status } from './pages.js';

export async function pageDetail(site, pageId, refreshSite) {
  const base = `/sites/${site.id}/pages/${pageId}`;
  let page = await api.get(base);
  /** Tag -> severity, to colour the page's tags. */
  const tags = await api.all(`/sites/${site.id}/tags`);
  const severities = Object.fromEntries(tags.map((entry) => [entry.tag, entry.severity]));
  const facts = h('div', { class: 'card' });

  async function rescan() {
    await run(async () => {
      page = await api.post(`${base}/rescan`);
      draw();
    }, 'The page is scanned next.');
    refreshSite().catch(() => {});
  }

  async function reload() {
    page = await api.get(base);
    draw();
    issues.refresh();
    refreshSite().catch(() => {});
  }

  function draw() {
    fill(
      facts,
      h(
        'div',
        { class: 'head' },
        h(
          'div',
          null,
          h('h2', null, clip(h('code', null, page.path)), badge(page.state, `state-${page.state}`)),
          h('a', { href: page.url, target: '_blank', rel: 'noopener noreferrer' }, page.url),
        ),
        h('div', { class: 'actions' }, button('Scan again now', rescan, 'primary'), button('Reload', reload)),
      ),
      h(
        'dl',
        { class: 'facts' },
        fact('Status', status(page)),
        fact('Tags', h('span', { class: 'tags' }, page.tags.map((name) => tag(name, severities[name], page.tag_counts[name])))),
        fact('Title', page.title ?? '–'),
        fact('Type', page.content_type ?? '–'),
        fact('Response time', page.response_ms == null ? '–' : `${page.response_ms} ms`),
        fact('Indexable', page.indexable == null ? '–' : page.indexable ? 'yes' : 'no'),
        fact('In sitemap', page.in_sitemap ? 'yes' : 'no'),
        fact('Always scanned', page.always_scan ? 'yes' : 'no'),
        page.redirect_to && fact('Redirects to', clip(h('code', null, page.redirect_to))),
        fact('Found', source(site, page.source)),
        fact('Discovered', time(page.discovered_at)),
        fact('Last scanned', time(page.last_scanned_at)),
        fact('Next scan', page.next_scan_at ? time(page.next_scan_at) : 'with the next crawl'),
        page.ignored_issues > 0 && fact('Ignored issues', page.ignored_issues),
      ),
    );
  }

  const issues = pagedTable({
    path: `/sites/${site.id}/issues`,
    params: () => ({ page_id: pageId, severity: ['error', 'warning', 'info'], ignored: 'all' }),
    empty: 'No open issues on this page.',
    columns: issueColumns({ site, showPage: false, onChange: reload }),
  });

  const children = pagedTable({
    path: `/sites/${site.id}/pages`,
    // Everything found here, the linked files included: the count says so.
    params: () => ({ source_page_id: pageId, files: true }),
    empty: 'No pages were found through this page.',
    columns: pageColumns(site, () => severities),
    limit: 20,
  });

  draw();
  return h(
    'div',
    null,
    h('p', { class: 'crumbs' }, h('a', { href: `#/sites/${site.id}/pages` }, 'All pages')),
    facts,
    h('h3', null, 'Issues'),
    issues.el,
    h('h3', null, `Pages found through this page (${page.children_count})`),
    children.el,
  );
}

/** Where a page was found. */
function source(site, from) {
  switch (from.kind) {
    case 'seed':
      return 'always-scan list';
    case 'sitemap':
      return ['sitemap ', clip(h('code', null, from.url ?? ''))];
    default:
      return [
        { redirect: 'redirect from ', pagination: 'pagination on ' }[from.kind] ?? 'link on ',
        clip(h('a', { href: `#/sites/${site.id}/pages/${from.page_id}` }, from.path)),
      ];
  }
}

function fact(label, value) {
  return h('div', null, h('dt', null, label), h('dd', null, value));
}
