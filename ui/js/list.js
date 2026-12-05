// The counterpart to the API's list envelope: one table for every list, paged
// by following `links.prev` and `links.next`. No view has paging code.

import { api } from './api.js';
import { errorBox, fill, h } from './util.js';

/** How often a table loads the page it shows again by itself. */
const REFRESH_MS = 60_000;

/**
 * A paged table. It refreshes itself every minute while it is on screen.
 *
 * - `path`: the list endpoint below the API root, e.g. `/sites/4/pages`
 * - `params()`: the current filters, read on every `reload()`
 * - `columns`: `[{ title, cell: (item) => node or text, class }]`
 * - `empty`: text for a list without items
 * - `onLoad(data)`: called with every envelope that is shown
 *
 * Returns `{ el, reload, refresh }`: `reload()` starts at the first page
 * (after a filter changed), `refresh()` loads the page being shown again
 * (after an item changed).
 */
export function pagedTable({ path, params = () => ({}), columns, empty = 'Nothing here.', limit = 50, onLoad }) {
  const el = h('div', { class: 'list' }, h('p', { class: 'muted' }, 'Loading…'));
  let current = null;
  let latest = 0;

  /** `quiet`: a refresh nobody asked for; if it fails, what is shown stays. */
  async function show(link, quiet = false) {
    const request = ++latest;
    try {
      const data = link ? await api.get(link) : await api.get(path, { ...params(), limit });
      // A slower, older answer must not replace a newer one.
      if (request !== latest) return;
      current = data.links.self;
      fill(el, table(data), pager(data));
      onLoad?.(data);
    } catch (error) {
      if (request === latest && !quiet) el.replaceChildren(errorBox(error));
    }
  }

  // The crawler works all the time: keep the page being shown up to date.
  let mounted = false;
  const timer = setInterval(() => {
    if (!el.isConnected) {
      // Not in the document any more: the view was left.
      if (mounted) clearInterval(timer);
      return;
    }
    mounted = true;
    // Redrawing would close opened details and take a button from under the
    // cursor's focus; a tab nobody looks at needs no requests.
    const busy = document.hidden || el.querySelector('details[open]') || el.contains(document.activeElement);
    if (!busy) show(current, true);
  }, REFRESH_MS);

  function table(data) {
    if (data.items.length === 0) return h('p', { class: 'muted' }, empty);
    return h(
      'div',
      { class: 'table-wrap' },
      h(
        'table',
        null,
        h('thead', null, h('tr', null, columns.map((column) => h('th', { class: column.class }, column.title)))),
        h(
          'tbody',
          null,
          data.items.map((item) =>
            h('tr', null, columns.map((column) => h('td', { class: column.class }, column.cell(item)))),
          ),
        ),
      ),
    );
  }

  function pager(data) {
    if (data.total === 0) return null;
    const first = data.offset + 1;
    const last = data.offset + data.items.length;
    return h(
      'div',
      { class: 'pager' },
      h('span', { class: 'muted' }, `${first}–${last} of ${data.total}`),
      h('button', { type: 'button', disabled: !data.links.prev, onclick: () => show(data.links.prev) }, '‹ Previous'),
      h('button', { type: 'button', disabled: !data.links.next, onclick: () => show(data.links.next) }, 'Next ›'),
    );
  }

  show(null);
  return { el, reload: () => show(null), refresh: () => show(current) };
}

/** A row of filter controls above a table. */
export function filterBar(...controls) {
  return h('div', { class: 'filters' }, controls);
}
