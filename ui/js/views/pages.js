// The pages of a site, filtered by tag.

import { api } from '../api.js';
import { filterBar, pagedTable } from '../list.js';
import { badge, button, clip, debounce, fill, h, rememberedCheckbox, run, select, tag, time, toast } from '../util.js';

export async function pagesTab(site) {
  let selectedTag = null;
  /** Tag -> severity, to colour the tags in the table like in the bar. */
  let severities = {};

  const tagBar = h('div', { class: 'tagbar' });
  const onlyIssues = rememberedCheckbox('pages.onlyIssues', true, () => table.reload());
  const state = select([['', 'any state'], 'queued', 'fetching', 'retrying', 'done'], {
    onchange: () => table.reload(),
  });
  const search = h('input', {
    type: 'search',
    placeholder: 'Path contains…',
    oninput: debounce(() => table.reload()),
  });

  async function drawTags() {
    const tags = await api.all(`/sites/${site.id}/tags`);
    severities = Object.fromEntries(tags.map((entry) => [entry.tag, entry.severity]));
    fill(
      tagBar,
      tags.map((entry) =>
        h(
          'button',
          {
            type: 'button',
            class: `tagbutton ${entry.tag === selectedTag ? 'active' : ''}`,
            title: entry.tag === selectedTag ? 'Show all tags again' : `Only pages tagged ${entry.tag}`,
            onclick: () => {
              selectedTag = entry.tag === selectedTag ? null : entry.tag;
              table.reload();
            },
          },
          tag(entry.tag, entry.severity),
          ' ',
          entry.pages,
        ),
      ),
    );
  }

  // Before the table, which colours its tags by what the bar knows.
  await drawTags();

  // A chosen tag says which pages to show; the toggle would only get in its way.
  const filters = () => ({
    tag: selectedTag,
    has_issues: !selectedTag && onlyIssues.checked ? 'true' : '',
    state: state.value,
    q: search.value.trim(),
  });

  /** How many pages the filters match, on all pages of the list. */
  let listed = 0;
  const rescanButton = button('Rescan listed', rescanListed);
  rescanButton.title = 'Scans every page the filters match again, before all others';

  const table = pagedTable({
    path: `/sites/${site.id}/pages`,
    params: () => ({ ...filters(), sort: selectedTag || !onlyIssues.checked ? 'path' : '-open_errors' }),
    empty: 'No pages match. Untick "only pages with issues" to see all pages.',
    onLoad: (data) => {
      listed = data.total;
      rescanButton.disabled = listed === 0;
      // Counts change with every scan: keep the bar in step with the table.
      drawTags().catch(() => {});
    },
    columns: pageColumns(site, () => severities),
  });

  async function rescanListed() {
    // The same filters as the list, so it is the listed pages and no others.
    const chosen = filters();
    if (!confirm(`Scan the ${listed} listed ${listed === 1 ? 'page' : 'pages'} again now, before all others?`)) return;
    let pages = 0;
    const done = await run(async () => {
      ({ pages } = await api.post(`/sites/${site.id}/pages/rescan`, undefined, chosen));
    });
    if (done) {
      toast(`${pages} ${pages === 1 ? 'page is' : 'pages are'} scanned next.`);
      table.refresh();
    }
  }

  return h(
    'div',
    null,
    tagBar,
    filterBar(search, state, h('label', { class: 'check' }, onlyIssues, ' only pages with issues'), rescanButton),
    table.el,
  );
}

/** The columns of a page table; shared with the list of pages found through a page. */
export function pageColumns(site, severities = () => ({})) {
  return [
    {
      title: 'Path',
      class: 'path',
      cell: (page) => [
        clip(h('a', { href: `#/sites/${site.id}/pages/${page.id}` }, page.path)),
        page.title && h('div', { class: 'muted small' }, clip(h('span', null, page.title))),
      ],
    },
    { title: 'State', cell: (page) => badge(page.state, `state-${page.state}`) },
    { title: 'Status', class: 'num', cell: (page) => status(page) },
    {
      title: 'Tags',
      cell: (page) => h('span', { class: 'tags' }, page.tags.map((name) => tag(name, severities()[name], page.tag_counts[name]))),
    },
    { title: 'Last scanned', cell: (page) => time(page.last_scanned_at) },
  ];
}

/** The HTTP status of the last scan, or why there was none. */
export function status(page) {
  if (page.status == null) {
    return page.fetch_error ? badge(page.fetch_error, 'error') : h('span', { class: 'muted' }, '–');
  }
  const kind = page.status >= 400 ? 'error' : page.status >= 300 ? 'info' : 'ok';
  return badge(page.status, kind);
}
