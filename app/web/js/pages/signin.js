/* Sign in: the owner's way into the workspace where no proxy signs them in. One card without the shell: the owner
   account made with the setup code the server printed, sign-in (with a code when two-factor authentication is on:
   the field is always there, since the page is not told), and a password reset with the code of
   `singularrd reset-password`. Each step comes back to the page asked for. */
(() => {
  'use strict';
  const { html, raw } = MQ;
  const doc = document;
  /* Only an address of this workspace: a path from its root, never another site. */
  const next = (() => {
    const asked = new URLSearchParams(location.search).get('next') || '';
    return /^\/(?![/\\])/.test(asked) && !/[\u0000-\u001f]/.test(asked) ? asked : '/';
  })();
  const field = (name, label, attrs, help = '') => html`<div class="mq-field"><label for="si-${name}">${label}</label><input class="mq-input" id="si-${name}" name="${name}" ${raw(attrs)}>${help ? html`<small>${help}</small>` : ''}</div>`;
  const PASSWORD_HELP = '12 characters or more';
  const card = (title, body) => html`<main class="si"><section class="si-card" aria-labelledby="si-title"><header>${MQ.mark('horizon')}<h1 id="si-title">${title}</h1></header>${body}</section></main>`;
  const show = markup => { doc.body.innerHTML = String(markup); doc.body.dataset.ready = '1'; };
  const FORMS = {
    setup: () => card('Create owner account', html`<form data-step="setup" novalidate>
      ${field('code', 'Setup code', 'autocomplete="one-time-code" autocapitalize="characters" spellcheck="false" required', 'Printed in the server output at start')}
      ${field('email', 'Email', 'type="email" autocomplete="username" required')}
      ${field('password', 'Password', 'type="password" autocomplete="new-password" minlength="12" required', PASSWORD_HELP)}
      <p class="si-error" role="alert"></p>
      <button class="mq-btn mq-btn--primary" type="submit">Create account</button></form>`),
    signin: () => card('Sign in', html`<form data-step="signin" novalidate>
      ${field('email', 'Email', 'type="email" autocomplete="username" required autofocus')}
      ${field('password', 'Password', 'type="password" autocomplete="current-password" required')}
      ${field('code', 'Code', 'autocomplete="one-time-code" spellcheck="false"', 'Authenticator or recovery code, when two-factor authentication is on')}
      <p class="si-error" role="alert"></p>
      <button class="mq-btn mq-btn--primary" type="submit">Sign in</button></form>
      <button class="mq-btn mq-btn--ghost mq-btn--sm si-other" type="button" data-to="reset">Reset password</button>`),
    reset: () => card('Reset password', html`<form data-step="reset" novalidate>
      ${field('code', 'Reset code', 'autocomplete="one-time-code" autocapitalize="characters" spellcheck="false" required', 'From singularrd reset-password')}
      ${field('password', 'New password', 'type="password" autocomplete="new-password" minlength="12" required', PASSWORD_HELP)}
      <p class="si-error" role="alert"></p>
      <button class="mq-btn mq-btn--primary" type="submit">Reset password</button></form>
      <button class="mq-btn mq-btn--ghost mq-btn--sm si-other" type="button" data-to="signin">Sign in</button>`),
  };
  const ROUTE = { setup: '/signin/setup', signin: '/signin', reset: '/signin/reset' };

  function open(step, view) {
    show(FORMS[step](view));
    const form = doc.querySelector('form');
    form.querySelector('input')?.focus();
    doc.querySelector('[data-to]')?.addEventListener('click', e => open(e.currentTarget.dataset.to, view));
    form.addEventListener('submit', async e => {
      e.preventDefault();
      const error = form.querySelector('.si-error');
      const button = form.querySelector('[type=submit]');
      const body = Object.fromEntries(new FormData(form));
      if (step === 'signin' && !body.code) delete body.code;
      error.textContent = '';
      button.disabled = true;
      const r = await MQ.send('POST', ROUTE[step], body);
      button.disabled = false;
      if (r.ok) {
        try { localStorage.removeItem('mq:ws'); } catch { /* private mode */ }
        /* A new owner goes on to the first-run setup. */
        location.replace(step === 'setup' ? '/setup' : next);
        return;
      }
      if (r.data?.code === 'singularr.csrf') { location.reload(); return; }
      error.textContent = r.data?.detail || r.data?.title || "Couldn't sign in";
      const wrong = form.querySelector(step === 'signin' ? '[name=password]' : '[name=code]');
      if (wrong && r.status === 401) { wrong.value = ''; wrong.focus(); }
    });
  }

  async function start() {
    /* Already signed in: straight on. */
    try {
      const me = await fetch('/api/v1/whoami', { headers: { Accept: 'application/json' }, cache: 'no-store' });
      if (me.ok) { location.replace(next); return; }
    } catch { /* not reached: the sign-in page says so below */ }
    let view = null;
    try {
      const r = await fetch('/api/v1/signin', { headers: { Accept: 'application/json' }, cache: 'no-store' });
      view = r.ok ? await r.json() : r.status === 404 ? { password: false } : null;
    } catch { view = null; }
    if (!view) {
      show(card('Sign in', html`${MQ.empty("Couldn't reach the server", '', 'alert', html`<button class="mq-btn mq-btn--sm" type="button" data-retry>Retry</button>`)}`));
      doc.querySelector('[data-retry]').addEventListener('click', () => location.reload());
      return;
    }
    if (!view.password || (view.proxy && !view.account)) {
      show(card('Sign in', MQ.empty(view.password ? 'Proxy sign-in' : 'Password sign-in off', '', 'lock', html`<a class="mq-btn mq-btn--sm" href="${next}">Open workspace</a>`)));
      return;
    }
    open(view.setup ? 'setup' : 'signin', view);
  }
  start();
})();
