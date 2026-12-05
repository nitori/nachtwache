// The settings of a site, and deleting it.

import { api } from '../api.js';
import { button, field, h, lines, run } from '../util.js';
import { loadKinds } from './issues.js';

export function settingsTab(site) {
  const settings = site.settings;

  const text = (value, attrs = {}) => h('input', { type: 'text', value, ...attrs });
  const number = (value, min) => h('input', { type: 'number', value, min, required: true });
  const list = (values, placeholder) =>
    h('textarea', { rows: 10, placeholder, value: values.join('\n') });

  const name = text(site.name, { required: true });
  const noindex = h('input', { type: 'checkbox', checked: site.expect_noindex });
  const alwaysScan = list(site.always_scan, '/');
  const intervalMin = number(settings.interval_min_s, 0);
  const intervalMax = number(settings.interval_max_s, 0);
  const discoverMin = number(settings.discover_interval_min_s, 0);
  const discoverMax = number(settings.discover_interval_max_s, 0);
  const maxPages = number(settings.max_pages, 1);
  const exclude = list(settings.exclude_patterns, '^/suche/');
  const ignoreParams = list(settings.ignore_query_params, '^utm_');
  const canonicalParams = list(settings.canonical_ignore_params, 'utm_source');
  const pagination = list(settings.pagination_selectors, '.pagination');
  const errorPatterns = list(settings.error_patterns, 'Es ist ein Fehler aufgetreten');
  const emails = list(settings.notify_emails, 'name@example.org');

  // One checkbox per kind; a ticked kind is not reported for this site.
  const disabled = new Set(settings.disabled_checks);
  const checks = h('div', { class: 'checks' }, h('span', { class: 'muted' }, 'Loading…'));
  loadKinds()
    .then((kinds) =>
      checks.replaceChildren(
        ...kinds.map((entry) =>
          h(
            'label',
            { class: 'check' },
            h('input', {
              type: 'checkbox',
              checked: disabled.has(entry.kind),
              onchange: (event) =>
                event.target.checked ? disabled.add(entry.kind) : disabled.delete(entry.kind),
            }),
            ' ',
            h('code', null, entry.kind),
          ),
        ),
      ),
    )
    .catch(() => checks.replaceChildren('The kinds could not be loaded.'));

  async function save(event) {
    event.preventDefault();
    const saved = await run(
      () =>
        api.patch(`/sites/${site.id}`, {
          name: name.value.trim(),
          expect_noindex: noindex.checked,
          always_scan: lines(alwaysScan.value),
          settings: {
            interval_min_s: Number(intervalMin.value),
            interval_max_s: Number(intervalMax.value),
            discover_interval_min_s: Number(discoverMin.value),
            discover_interval_max_s: Number(discoverMax.value),
            max_pages: Number(maxPages.value),
            exclude_patterns: lines(exclude.value),
            ignore_query_params: lines(ignoreParams.value),
            canonical_ignore_params: lines(canonicalParams.value),
            pagination_selectors: lines(pagination.value),
            error_patterns: lines(errorPatterns.value),
            disabled_checks: [...disabled],
            notify_emails: lines(emails.value),
          },
        }),
      'Saved. Changes to checks apply as pages are scanned again; "Rescan" applies them everywhere now.',
    );
    // Show the site as it is stored now, header included.
    if (saved) window.dispatchEvent(new HashChangeEvent('hashchange'));
  }

  async function remove() {
    const typed = prompt(
      `This deletes ${site.origin} with all its pages, issues and ignore rules.\nType the origin to confirm:`,
    );
    if (typed == null) return;
    if (typed.trim() !== site.origin) {
      alert('That is not the origin. Nothing was deleted.');
      return;
    }
    const deleted = await run(() => api.delete(`/sites/${site.id}`), 'Site deleted.');
    if (deleted) location.hash = '#/sites';
  }

  return h(
    'div',
    null,
    h(
      'form',
      { class: 'card settings', onsubmit: save },
      h('h2', null, 'Settings'),
      h(
        'div',
        { class: 'row' },
        field('Name', name),
        field('Origin', text(site.origin, { disabled: true }), 'Cannot be changed. Add a new site instead.'),
      ),
      h('label', { class: 'check' }, noindex, ' development or staging site: noindex is expected, indexable pages are reported'),
      h(
        'div',
        { class: 'row' },
        field(
          'Pause between requests: new pages, from (s)',
          discoverMin,
          'The fast pace, used while the site has pages that were never scanned.',
        ),
        field('to (s)', discoverMax),
        field('Most pages kept', maxPages),
      ),
      h(
        'div',
        { class: 'row' },
        field(
          'Pause between requests: rescans, from (s)',
          intervalMin,
          'The slow pace, used for the daily rescans of known pages.',
        ),
        field('to (s)', intervalMax),
        h('div', { class: 'field' }),
      ),
      h(
        'div',
        { class: 'row' },
        field('Always scanned', alwaysScan, 'One path per line. Scanned first every day and never dropped.'),
        field('Not crawled', exclude, 'One regular expression per line, on path and query.'),
        field('Pagination wrappers', pagination, [
          'One CSS selector per line, like ',
          h('code', null, '.pagination'),
          '. The links inside lead to the other pages of a list; only the first 2 are followed, and not further from there.',
        ]),
      ),
      h(
        'div',
        { class: 'row' },
        field('Ignored query parameters', ignoreParams, [
          'Removed from every link before it is followed. One per line: ',
          h('code', null, 'name'),
          ' is that parameter, ',
          h('code', null, '^name'),
          ' every one starting with it, ',
          h('code', null, '~name'),
          ' every one containing it.',
        ]),
        field(
          'Query parameters that are no difference to the canonical URL',
          canonicalParams,
          'Written the same way. Links are still followed as written; the parameters only don\'t count when a link is compared with a canonical URL.',
        ),
        field('Own error texts', errorPatterns, 'One regular expression per line. A match in a page is an error.'),
      ),
      h(
        'div',
        { class: 'row' },
        field('Extra recipients of the digest', emails, 'One email address per line.'),
        h('div', { class: 'field' }),
        h('div', { class: 'field' }),
      ),
      h('div', { class: 'field' }, h('span', { class: 'label' }, 'Not reported for this site'), checks),
      h('button', { type: 'submit', class: 'primary' }, 'Save'),
    ),
    h(
      'div',
      { class: 'card' },
      h('h2', null, 'Delete site'),
      h('p', null, 'Stops the crawl and deletes all pages, issues and ignore rules of the site.'),
      button('Delete site…', remove, 'danger'),
    ),
  );
}
