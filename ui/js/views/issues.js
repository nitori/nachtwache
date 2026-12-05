// Issue lists: of one site, and across all sites.

import { api } from '../api.js';
import { filterBar, pagedTable } from '../list.js';
import { badge, button, clip, h, run, select, time } from '../util.js';

/**
 * Kinds a page can have several issues of: one per link target, one per
 * pattern. Only for these does "only this one" differ from "on this page".
 */
const SEVERAL_PER_PAGE = ['broken_link', 'link_to_redirect', 'link_not_canonical', 'custom_pattern'];

let kindsRequest;

/** Every kind of issue, as `{ kind, scope }`. Asked for once. */
export function loadKinds() {
  kindsRequest ??= api.all('/kinds').catch((error) => {
    kindsRequest = undefined;
    throw error;
  });
  return kindsRequest;
}

/** Severity, kind and message of an issue on one line. */
export function issueSummary(issue) {
  return [badge(issue.severity, issue.severity), ' ', h('code', null, issue.kind), ' ', issue.message];
}

/** Creates the rule that silences an issue: for its whole page, or only this occurrence. */
function ignore(issue, scope, onChange) {
  return run(async () => {
    await api.post(`/sites/${issue.site_id}/issues/${issue.id}/ignore`, { scope });
    onChange();
  }, 'Ignored. The rule is in the ignore rules tab.');
}

/**
 * The columns of an issue table.
 * - `site`: the site all issues belong to, if there is one
 * - `siteNames`: id -> name, for a list across sites
 * - `showPage`: whether the page is a column (not on the page's own view)
 * - `onChange()`: called after an issue was ignored
 */
export function issueColumns({ site, siteNames, showPage = true, onChange }) {
  return [
    siteNames && {
      title: 'Site',
      cell: (issue) =>
        h('a', { href: `#/sites/${issue.site_id}/issues` }, siteNames[issue.site_id] ?? `Site ${issue.site_id}`),
    },
    { title: 'Severity', cell: (issue) => badge(issue.severity, issue.severity) },
    { title: 'Kind', class: 'nowrap', cell: (issue) => h('code', null, issue.kind) },
    showPage && {
      title: 'Page',
      class: 'path',
      cell: (issue) =>
        issue.page
          ? clip(h('a', { href: `#/sites/${issue.site_id}/pages/${issue.page.id}` }, issue.page.path))
          : h('span', { class: 'muted' }, 'whole site'),
    },
    {
      title: 'Message',
      cell: (issue) => [
        h('div', { class: 'message' }, issue.message),
        Object.keys(issue.details).length > 0 &&
          h(
            'details',
            null,
            h('summary', { class: 'muted small' }, 'Details'),
            h('pre', null, JSON.stringify(issue.details, null, 2)),
          ),
      ],
    },
    {
      title: 'First seen',
      cell: (issue) => [
        time(issue.first_seen_at),
        issue.resolved_at && h('div', { class: 'muted small' }, 'resolved ', time(issue.resolved_at)),
      ],
    },
    {
      title: '',
      class: 'actions',
      cell: (issue) => {
        if (issue.ignored) return badge('ignored', 'tag');
        if (issue.resolved_at) return badge('resolved', 'ok');
        // Without a page there is nothing a rule could match.
        if (!issue.page) return null;
        return [
          button('Ignore on page', () => ignore(issue, 'page', onChange)),
          SEVERAL_PER_PAGE.includes(issue.kind) && button('Ignore this one', () => ignore(issue, 'issue', onChange)),
        ];
      },
    },
  ].filter(Boolean);
}

/** The filter controls shared by both issue lists, and the parameters they stand for. */
function issueFilters(reload) {
  const severity = select(
    [
      ['problems', 'errors and warnings'],
      ['error', 'errors'],
      ['warning', 'warnings'],
      ['info', 'info'],
      ['all', 'all severities'],
    ],
    { onchange: reload },
  );
  const kind = select([['', 'any kind']], { onchange: reload });
  const state = select([['open', 'open'], ['resolved', 'resolved'], ['all', 'open and resolved']], {
    onchange: reload,
  });
  const ignored = select([['false', 'not ignored'], ['true', 'ignored only'], ['all', 'with ignored']], {
    onchange: reload,
  });

  loadKinds()
    .then((kinds) => kind.append(...kinds.map((entry) => h('option', { value: entry.kind }, entry.kind))))
    .catch(() => {});

  const severities = { problems: ['error', 'warning'], all: ['error', 'warning', 'info'] };
  return {
    bar: filterBar(severity, kind, state, ignored),
    params: () => ({
      severity: severities[severity.value] ?? [severity.value],
      kind: kind.value,
      state: state.value,
      ignored: ignored.value,
    }),
  };
}

export function issuesTab(site, refreshSite) {
  const filters = issueFilters(() => table.reload());
  const table = pagedTable({
    path: `/sites/${site.id}/issues`,
    params: filters.params,
    empty: 'No issues match.',
    columns: issueColumns({
      site,
      onChange: () => {
        table.refresh();
        refreshSite().catch(() => {});
      },
    }),
  });
  return h('div', null, filters.bar, table.el);
}

export async function allIssuesView() {
  const sites = await api.all('/sites');
  const siteNames = Object.fromEntries(sites.map((site) => [site.id, site.name]));

  const filters = issueFilters(() => table.reload());
  const table = pagedTable({
    path: '/issues',
    params: filters.params,
    empty: 'No issues match.',
    columns: issueColumns({ siteNames, onChange: () => table.refresh() }),
  });
  return h('section', null, h('h1', null, 'Issues of all sites'), filters.bar, table.el);
}
