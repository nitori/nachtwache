// The ignore rules of a site: what is silenced, and a form to add a rule by pattern.

import { api } from '../api.js';
import { pagedTable } from '../list.js';
import { button, field, h, run, select, time } from '../util.js';
import { loadKinds } from './issues.js';

export function ignoreRulesTab(site, refreshSite) {
  const base = `/sites/${site.id}/ignore-rules`;

  const changed = () => {
    table.refresh();
    refreshSite().catch(() => {});
  };

  async function remove(rule) {
    const target = rule.path ?? rule.path_pattern;
    if (!confirm(`Delete the rule for ${rule.kind} on ${target}? Its ${rule.matching_issues} issue(s) count again at once.`)) {
      return;
    }
    await run(() => api.delete(`${base}/${rule.id}`), 'Rule deleted.');
    changed();
  }

  const table = pagedTable({
    path: base,
    empty: 'No ignore rules. Issues can be ignored from the issue lists, or by pattern below.',
    columns: [
      { title: 'Kind', class: 'nowrap', cell: (rule) => h('code', null, rule.kind) },
      {
        title: 'Where',
        cell: (rule) =>
          rule.path
            ? ['page ', h('code', null, rule.path)]
            : ['paths matching ', h('code', null, rule.path_pattern)],
      },
      {
        title: 'Only',
        cell: (rule) => (rule.fingerprint ? h('code', null, rule.fingerprint) : h('span', { class: 'muted' }, 'all')),
      },
      { title: 'Note', cell: (rule) => rule.note },
      { title: 'Silences', class: 'num', cell: (rule) => rule.matching_issues },
      { title: 'Created', cell: (rule) => time(rule.created_at) },
      { title: '', class: 'actions', cell: (rule) => button('Delete', () => remove(rule), 'danger') },
    ],
  });

  return h('div', null, table.el, addForm(base, changed));
}

function addForm(base, changed) {
  const kind = select([], { required: true });
  const where = select([
    ['path_pattern', 'paths matching the pattern'],
    ['path', 'exactly the path'],
  ]);
  const value = h('input', { type: 'text', required: true, placeholder: '^/kategorie/' });
  const note = h('input', { type: 'text', placeholder: 'why this is intended' });

  // Rules match by path, so only kinds of page issues can be ignored.
  loadKinds()
    .then((kinds) =>
      kind.append(
        ...kinds
          .filter((entry) => entry.scope === 'page')
          .map((entry) => h('option', { value: entry.kind }, entry.kind)),
      ),
    )
    .catch(() => {});

  async function submit(event) {
    event.preventDefault();
    const added = await run(
      () =>
        api.post(base, {
          kind: kind.value,
          [where.value]: value.value.trim(),
          note: note.value.trim(),
        }),
      'Rule added. Matching issues are ignored at once.',
    );
    if (added) {
      value.value = '';
      note.value = '';
      changed();
    }
  }

  return h(
    'form',
    { class: 'card', onsubmit: submit },
    h('h2', null, 'Add a rule'),
    h(
      'div',
      { class: 'row' },
      field('Ignore', kind),
      field('on', where),
      field('Path or pattern', value, 'A pattern is a regular expression on path and query.'),
      field('Note', note),
    ),
    h('button', { type: 'submit', class: 'primary' }, 'Add rule'),
  );
}
