// The daily report email: how it is set up on the server, and a button to
// try the way it takes.

import { api } from '../api.js';
import { badge, button, fill, h, time } from '../util.js';

function fact(label, value) {
  return h('div', null, h('dt', null, label), h('dd', null, value ?? h('span', { class: 'muted' }, '–')));
}

function code(value) {
  return value == null || value === '' ? null : h('code', null, value);
}

export async function reportView() {
  const settings = await api.get('/report');
  const { smtp, sendmail } = settings;
  const viaSmtp = settings.transport === 'smtp';

  const result = h('div', { 'aria-live': 'polite' });
  const send = button('Send test email', async () => {
    send.disabled = true;
    fill(result, h('p', { class: 'muted' }, 'Sending… this can take up to a minute.'));
    try {
      const outcome = await api.post('/report/test');
      fill(
        result,
        outcome.sent
          ? h('p', null, badge('sent', 'ok'), ' The email was handed over. Check the inbox of the recipients.')
          : h('div', { class: 'error', role: 'alert' }, h('strong', null, 'The email was not sent.'), h('pre', null, outcome.error)),
      );
    } catch (error) {
      fill(result, h('div', { class: 'error', role: 'alert' }, h('strong', null, error?.message ?? String(error))));
    }
    send.disabled = false;
  });

  return h(
    'div',
    null,
    h('h1', null, 'Report email'),
    h(
      'section',
      { class: 'card' },
      h(
        'div',
        { class: 'head' },
        h(
          'h2',
          null,
          'Settings ',
          settings.enabled ? badge('on', 'ok') : badge('off', 'warning'),
        ),
      ),
      settings.problem && h('p', null, settings.problem),
      h(
        'p',
        { class: 'muted small' },
        'As the running server sees them. They come from its environment or nachtwache.toml and are changed there.',
      ),
      h(
        'dl',
        { class: 'facts stretch' },
        fact('Sender', code(settings.sender)),
        fact('Recipients', settings.recipients.length ? h('ul', { class: 'plain' }, settings.recipients.map((one) => h('li', null, h('code', null, one)))) : null),
        fact('Goes out at', `${settings.time} (${settings.timezone})`),
        fact('Next report', time(settings.next_report_at)),
        fact('Sent through', viaSmtp ? 'SMTP' : 'sendmail'),
      ),
      h('h3', null, 'SMTP', viaSmtp ? null : h('span', { class: 'muted' }, ' (not used: no host is set)')),
      h(
        'dl',
        { class: 'facts stretch' },
        fact('Host', code(smtp.host)),
        fact('Port', smtp.port),
        fact('Encryption', code(smtp.tls)),
        fact('User name', code(smtp.username)),
        fact('Password', smtp.password_length == null ? 'not set' : `${smtp.password_length} characters`),
      ),
      h('h3', null, 'sendmail', viaSmtp ? h('span', { class: 'muted' }, ' (not used: an SMTP host is set)') : null),
      h(
        'dl',
        { class: 'facts stretch' },
        fact('Path', code(sendmail.path)),
        fact('Found on the server', sendmail.exists ? 'yes' : 'no'),
      ),
    ),
    h(
      'section',
      { class: 'card' },
      h('h2', null, 'Test'),
      h('p', null, 'Sends a short test email from the sender to the recipients, the way the report goes.'),
      h('div', { class: 'actions' }, send),
      result,
    ),
  );
}
