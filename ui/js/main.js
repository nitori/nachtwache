// Entry point: loads the configuration and shows the view the URL hash names.
// Routing by hash (`#/sites/4/pages`) needs nothing from the web server.

import { init } from './api.js';
import { errorBox } from './util.js';
import { allIssuesView } from './views/issues.js';
import { reportView } from './views/report.js';
import { siteView } from './views/site.js';
import { sitesView } from './views/sites.js';

/**
 * A view is `(context, ...matches) => node` (or a promise of one). `context`
 * has `onLeave(fn)`, for timers that must stop when the view is replaced.
 */
const routes = [
  [/^\/sites$/, sitesView],
  [/^\/issues$/, allIssuesView],
  [/^\/report$/, reportView],
  [/^\/sites\/(\d+)$/, (context, id) => siteView(context, id, 'pages')],
  [/^\/sites\/(\d+)\/pages\/(\d+)$/, (context, id, pageId) => siteView(context, id, 'pages', pageId)],
  [/^\/sites\/(\d+)\/(pages|issues|dns|ignore-rules|settings)$/, siteView],
];

const app = document.getElementById('app');
let leave = [];
let shown = 0;

async function render() {
  const path = location.hash.replace(/^#/, '') || '/sites';
  leave.forEach((fn) => fn());
  leave = [];
  const mine = ++shown;
  const context = { onLeave: (fn) => leave.push(fn) };

  for (const [pattern, view] of routes) {
    const match = pattern.exec(path);
    if (!match) continue;
    try {
      const node = await view(context, ...match.slice(1));
      // The user may have moved on while the view was loading.
      if (mine === shown) app.replaceChildren(node);
    } catch (error) {
      if (mine === shown) app.replaceChildren(errorBox(error));
    }
    window.scrollTo(0, 0);
    return;
  }
  app.replaceChildren(errorBox(new Error(`There is no view for ${path}.`)));
}

try {
  await init();
  window.addEventListener('hashchange', render);
  await render();
} catch (error) {
  app.replaceChildren(errorBox(error));
}
