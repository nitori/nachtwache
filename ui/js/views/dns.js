// The DNS records of a site: what they are now, and every change since they
// were first looked up.

import { api } from '../api.js';
import { pagedTable } from '../list.js';
import { button, h, run, time } from '../util.js';

/** The values of a record, one per line; long texts (SPF, DKIM) wrap. */
function values(list, kind = '') {
  return h('ul', { class: `plain dns-values ${kind}` }, list.map((value) => h('li', null, h('code', null, value))));
}

export function dnsTab(site) {
  const base = `/sites/${site.id}/dns`;

  if (site.expect_noindex) {
    return h(
      'p',
      { class: 'muted' },
      'DNS records are not tracked for a development or staging site. Untick the setting to track them.',
    );
  }

  const records = pagedTable({
    path: base,
    limit: 100,
    empty: 'No DNS records yet. They are looked up shortly after a site is added, then once a day.',
    columns: [
      { title: 'Name', class: 'nowrap', cell: (record) => h('code', null, record.name) },
      { title: 'Type', cell: (record) => h('code', null, record.type) },
      { title: 'Values', class: 'dns', cell: (record) => values(record.values) },
      { title: 'Changed', cell: (record) => time(record.changed_at) },
      { title: 'Looked up', cell: (record) => time(record.checked_at) },
    ],
  });

  const changes = pagedTable({
    path: `${base}/changes`,
    empty: 'No changes since the records were first looked up.',
    columns: [
      { title: 'When', class: 'nowrap', cell: (change) => time(change.changed_at) },
      { title: 'Name', class: 'nowrap', cell: (change) => h('code', null, change.name) },
      { title: 'Type', cell: (change) => h('code', null, change.type) },
      {
        title: 'Removed',
        class: 'dns',
        cell: (change) => (change.removed.length ? values(change.removed, 'removed') : h('span', { class: 'muted' }, '–')),
      },
      {
        title: 'Added',
        class: 'dns',
        cell: (change) => (change.added.length ? values(change.added, 'added') : h('span', { class: 'muted' }, '–')),
      },
    ],
  });

  async function check() {
    const done = await run(() => api.post(`${base}/check`), 'The records are being looked up.');
    // The lookups take a few seconds; show what they found without a reload.
    if (done) {
      setTimeout(() => {
        records.refresh();
        changes.refresh();
      }, 5000);
    }
  }

  return h(
    'div',
    null,
    h(
      'div',
      { class: 'filters' },
      h('span', { class: 'muted' }, 'Looked up once a day, for the host and for its registrable domain.'),
      button('Look up now', check),
    ),
    records.el,
    h('h2', null, 'Changes'),
    changes.el,
  );
}
