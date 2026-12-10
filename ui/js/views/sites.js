// The list of sites and the form to add one.

import { api } from '../api.js';
import { filterBar, pagedTable } from '../list.js';
import { badge, debounce, duration, field, h, run, select, time } from '../util.js';

export function sitesView() {
  const state = select([['', 'any state'], 'crawling', 'idle', 'throttled', 'stopped'], {
    onchange: () => table.reload(),
  });
  const hasIssues = h('input', { type: 'checkbox', onchange: () => table.reload() });
  const search = h('input', {
    type: 'search',
    placeholder: 'Name or origin',
    oninput: debounce(() => table.reload()),
  });
  const sort = select(
    [
      ['name', 'by name'],
      ['-errors', 'most errors first'],
      ['-last_scan_at', 'last scanned first'],
    ],
    { onchange: () => table.reload() },
  );

  const table = pagedTable({
    path: '/sites',
    params: () => ({
      state: state.value,
      has_issues: hasIssues.checked ? 'true' : '',
      q: search.value.trim(),
      sort: sort.value,
    }),
    empty: 'No sites. Add one below.',
    columns: [
      {
        title: 'Site',
        cell: (site) => [
          h('a', { href: `#/sites/${site.id}` }, site.name),
          h('div', { class: 'muted small' }, site.origin),
        ],
      },
      { title: 'State', cell: (site) => badge(site.state, `state-${site.state}`) },
      { title: 'Pages', class: 'num', cell: (site) => site.crawl.pages_total },
      // The number that moves while a site is crawled: pages waiting for a scan.
      { title: 'Queued', class: 'num', cell: (site) => quiet(site.crawl.pages_queued) },
      { title: 'Errors', class: 'num', cell: (site) => count(site.issues.errors, 'error') },
      { title: 'Warnings', class: 'num', cell: (site) => count(site.issues.warnings, 'warning') },
      { title: 'Last scan', cell: (site) => time(site.crawl.last_scan_at) },
      // How long the last full crawl of the site took.
      { title: 'Last crawl took', class: 'num', cell: (site) => duration(site.crawl.last_duration_s) },
    ],
  });

  return h(
    'section',
    null,
    h('h1', null, 'Sites'),
    filterBar(search, state, h('label', { class: 'check' }, hasIssues, ' with issues'), sort),
    table.el,
    addForm(),
  );
}

/** A plain number, greyed out when it is zero. */
function quiet(n) {
  return n > 0 ? n : h('span', { class: 'muted' }, '0');
}

/** A count that only stands out when it is not zero. */
export function count(n, kind) {
  return n > 0 ? badge(n, kind) : h('span', { class: 'muted' }, '0');
}

function addForm() {
  const url = h('input', { type: 'text', required: true, placeholder: 'www.example.org', oninput: preview });
  const name = h('input', { type: 'text', placeholder: 'defaults to the host' });
  const noindex = h('input', { type: 'checkbox' });
  const origin = h('small', { class: 'muted' });

  // A site is its origin: whatever else is in the URL is dropped.
  function preview() {
    const value = url.value.trim();
    try {
      origin.textContent = value ? `Site: ${new URL(/^https?:\/\//i.test(value) ? value : `https://${value}`).origin}` : '';
    } catch {
      origin.textContent = 'Not a valid URL';
    }
  }

  async function submit(event) {
    event.preventDefault();
    let site;
    const created = await run(async () => {
      site = await api.post('/sites', {
        url: url.value.trim(),
        name: name.value.trim() || undefined,
        expect_noindex: noindex.checked,
      });
    }, 'Site added. The crawl starts right away.');
    if (created) location.hash = `#/sites/${site.id}`;
  }

  return h(
    'form',
    { class: 'card', onsubmit: submit },
    h('h2', null, 'Add a site'),
    h(
      'div',
      { class: 'row' },
      field('URL', [url, origin]),
      field('Name', name),
      h('label', { class: 'check' }, noindex, ' development or staging site (noindex is expected)'),
    ),
    h('button', { type: 'submit', class: 'primary' }, 'Add site'),
  );
}
