// Small DOM helpers. Everything is built from nodes and text; nothing here or
// in the views writes HTML strings, so API content can never become markup.

/**
 * Creates an element. `attrs` are attributes, except: `class` (className),
 * `on…` (event listeners), and `value` / `checked` / `disabled` / `selected`
 * (properties). `null` and `false` attributes are left out. Children may be
 * nodes, strings, numbers, arrays of those, or `null`.
 */
export function h(tag, attrs, ...children) {
  const el = document.createElement(tag);
  let value;
  for (const [name, v] of Object.entries(attrs ?? {})) {
    if (v == null || v === false) continue;
    if (name.startsWith('on')) el.addEventListener(name.slice(2), v);
    else if (name === 'class') el.className = v;
    else if (name === 'value') value = v;
    else if (['checked', 'disabled', 'selected'].includes(name)) el[name] = true;
    else el.setAttribute(name, v === true ? '' : v);
  }
  append(el, children);
  // After the children: a <select> can only take a value its options have.
  if (value !== undefined) el.value = value;
  return el;
}

/**
 * Replaces the content of `el`. Takes children like `h` does; the DOM's own
 * `replaceChildren` would print `null`, `false` and arrays as text.
 */
export function fill(el, ...children) {
  el.replaceChildren();
  append(el, children);
}

function append(el, children) {
  for (const child of children) {
    if (child == null || child === false) continue;
    if (Array.isArray(child)) append(el, child);
    else el.append(child instanceof Node ? child : String(child));
  }
}

/** A point in time from the API, shown in local time. */
export function time(iso) {
  if (!iso) return h('span', { class: 'muted' }, '–');
  const text = new Date(iso).toLocaleString(undefined, {
    dateStyle: 'short',
    timeStyle: 'short',
  });
  return h('time', { datetime: iso, title: iso }, text);
}

/** A number of seconds as people say it: "42 s", "14 min", "1 h 5 min". */
export function duration(seconds) {
  if (seconds == null) return h('span', { class: 'muted' }, '–');
  if (seconds < 60) return `${seconds} s`;
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `${minutes} min`;
  const hours = Math.floor(minutes / 60);
  if (hours < 48) return minutes % 60 ? `${hours} h ${minutes % 60} min` : `${hours} h`;
  return `${Math.round(hours / 24)} days`;
}

/** A small coloured label: a state, a severity, a tag. */
export function badge(text, kind = '') {
  return h('span', { class: `badge ${kind}` }, text);
}

/**
 * The badge of a tag. `severity` colours it, if it is known. `count` is the
 * number of issues behind it on a page, shown when there are several.
 */
export function tag(name, severity, count = 1) {
  const el = badge(count > 1 ? `${name} ×${count}` : name, name === 'ok' ? 'ok' : (severity ?? 'tag'));
  if (count > 1) el.title = `${count} issues of this kind on the page`;
  return el;
}

/**
 * Keeps an element on one line, cut off with "…" where it gets too long.
 * The whole text is its tooltip.
 */
export function clip(el) {
  el.classList.add('clip');
  el.title = el.textContent;
  return el;
}

/**
 * A checkbox whose state is kept in the browser, so it is the same after a
 * reload and on every site. `name` tells the kept choices apart.
 */
export function rememberedCheckbox(name, fallback, onchange) {
  const key = `nachtwache.${name}`;
  let stored = null;
  try {
    stored = localStorage.getItem(key);
  } catch {
    // No storage (private mode, blocked): the choice lasts until the reload.
  }
  return h('input', {
    type: 'checkbox',
    checked: stored == null ? fallback : stored === '1',
    onchange: (event) => {
      try {
        localStorage.setItem(key, event.target.checked ? '1' : '0');
      } catch {
        // See above.
      }
      onchange();
    },
  });
}

export function button(label, onclick, kind = '') {
  return h('button', { type: 'button', class: kind, onclick }, label);
}

/** A labelled form control, with an optional hint below it. */
export function field(label, control, hint) {
  return h(
    'label',
    { class: 'field' },
    h('span', { class: 'label' }, label),
    control,
    hint && h('small', { class: 'muted' }, hint),
  );
}

/** A <select> from `[value, label]` pairs (or plain strings). */
export function select(options, attrs = {}) {
  return h(
    'select',
    attrs,
    options.map((option) => {
      const [value, label] = Array.isArray(option) ? option : [option, option];
      return h('option', { value }, label);
    }),
  );
}

/** What went wrong, for display inside a view. */
export function errorBox(error) {
  const fields = Object.entries(error?.fields ?? {});
  return h(
    'div',
    { class: 'error', role: 'alert' },
    h('strong', null, error?.message ?? String(error)),
    fields.length > 0 &&
      h('ul', null, fields.map(([name, problem]) => h('li', null, h('code', null, name), ' ', problem))),
  );
}

/** A short message in the corner that goes away by itself. */
export function toast(message, kind = 'ok') {
  const el = h('div', { class: `toast ${kind}` }, message);
  document.getElementById('toasts').append(el);
  setTimeout(() => el.remove(), kind === 'bad' ? 8000 : 3500);
}

/**
 * Runs an action from a button or form: reports failure as a toast and
 * success with `done`, if given. Returns whether it worked.
 */
export async function run(action, done) {
  try {
    await action();
    if (done) toast(done);
    return true;
  } catch (error) {
    const fields = Object.entries(error?.fields ?? {})
      .map(([name, problem]) => `${name}: ${problem}`)
      .join('; ');
    toast(fields ? `${error.message} (${fields})` : (error?.message ?? String(error)), 'bad');
    return false;
  }
}

/** One value per non-empty line of a textarea. */
export function lines(text) {
  return text
    .split('\n')
    .map((line) => line.trim())
    .filter((line) => line !== '');
}

/** Calls `fn` once the input has been quiet for a moment. */
export function debounce(fn, ms = 300) {
  let timer;
  return (...args) => {
    clearTimeout(timer);
    timer = setTimeout(() => fn(...args), ms);
  };
}
