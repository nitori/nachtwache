// The one place that talks to nachtwache: base URL, token, JSON and errors.

let base; // URL of the API root, e.g. https://nachtwache.example.org/api/v1
let token;

/** A failed API call, with the fields of the API's error object. */
export class ApiError extends Error {
  constructor(status, body) {
    super(body?.message ?? `The API answered with status ${status}`);
    this.status = status;
    this.code = body?.error;
    this.fields = body?.fields ?? {};
  }
}

/** Loads `config.json`, which lies next to index.html and is not in the repository. */
export async function init() {
  const response = await fetch('config.json', { cache: 'no-store' });
  if (!response.ok) {
    throw new Error(
      `config.json could not be loaded (status ${response.status}). ` +
        'Copy config.example.json to config.json and enter an API token.',
    );
  }
  const config = await response.json();
  if (!config.token) throw new Error('config.json contains no "token".');
  base = new URL((config.api ?? '/api/v1').replace(/\/+$/, ''), location.href);
  token = config.token;
}

/**
 * The URL for a path below the API root (`/sites/4`) or for a link from a
 * list envelope, which is a full path (`/api/v1/sites?limit=50&offset=50`).
 */
function urlFor(path, params) {
  const isLink = path.startsWith(`${base.pathname}/`) || path.startsWith(`${base.pathname}?`);
  const url = new URL(isLink ? path : base.pathname + path, base);
  for (const [name, value] of Object.entries(params ?? {})) {
    if (value == null || value === '') continue;
    if (Array.isArray(value)) value.forEach((one) => url.searchParams.append(name, one));
    else url.searchParams.set(name, value);
  }
  return url;
}

async function request(method, path, { params, body } = {}) {
  const headers = { Authorization: `Bearer ${token}` };
  if (body !== undefined) headers['Content-Type'] = 'application/json';

  let response;
  try {
    response = await fetch(urlFor(path, params), {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
      // The token is all the API wants; the basic-auth login of the static
      // files is none of its business.
      credentials: 'omit',
    });
  } catch {
    throw new Error('The API cannot be reached.');
  }

  const text = await response.text();
  let data = null;
  try {
    data = text ? JSON.parse(text) : null;
  } catch {
    // Not JSON: an error page of something in between.
  }
  if (!response.ok) throw new ApiError(response.status, data);
  return data;
}

export const api = {
  get: (path, params) => request('GET', path, { params }),
  post: (path, body, params) => request('POST', path, { body, params }),
  patch: (path, body) => request('PATCH', path, { body }),
  delete: (path) => request('DELETE', path),

  /** All items of a short list (tags, kinds), following `links.next`. */
  async all(path, params) {
    const items = [];
    let page = await request('GET', path, { params: { ...params, limit: 500 } });
    items.push(...page.items);
    while (page.links.next) {
      page = await request('GET', page.links.next);
      items.push(...page.items);
    }
    return items;
  },
};
