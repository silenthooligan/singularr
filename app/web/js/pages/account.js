/* Account: the owner signed in with a password keeps the account here. The password (a change ends every other
   session), the sessions (each can be ended), and two-factor authentication with its one-time recovery codes. The
   new key and the recovery codes are shown once, in the answer that makes them. */
(() => {
  'use strict';
  const { html, raw, icon, fmt, $ } = MQ;
  const panel = (title, body, extra = '') => html`<section class="mq-panel"><header class="mq-panel-head"><h3>${title}</h3>${extra ? html`<span class="ac-spacer"></span>${extra}` : ''}</header><div class="mq-panel-body">${body}</div></section>`;
  /* Ids carry the form's name: two forms on the page each ask for a password. */
  const field = (form, name, label, attrs, help = '') => html`<div class="mq-field"><label for="ac-${form}-${name}">${label}</label><input class="mq-input" id="ac-${form}-${name}" name="${name}" ${raw(attrs)}>${help ? html`<small>${help}</small>` : ''}</div>`;
  const password = (form, name = 'password', label = 'Password') => field(form, name, label, 'type="password" autocomplete="current-password" required');
  const status = on => html`<span class="mq-badge" data-tone="${on ? 'ok' : 'mute'}">${on ? 'On' : 'Off'}</span>`;

  MQ.page({
    id: 'account', title: 'Account',
    async render(root) {
      const wrap = MQ.el(html`<div class="mq-wrap ac"></div>`);
      root.replaceChildren(wrap);
      if (!MQ.live) { wrap.innerHTML = String(MQ.empty('No owner account', '', 'lock')); return; }
      const [account, sessions] = await Promise.all([MQ.api('/account'), MQ.api('/account/sessions')]);
      if (!account) { wrap.innerHTML = String(MQ.empty('No owner account', '', 'lock')); return; }
      wrap.innerHTML = String(html`
        <h1>Account</h1>
        ${panel('Sign-in', MQ.kv([['Email', account.email], ['Password changed', fmt.datetime(account.passwordChangedAt)]]))}
        ${panel('Password', html`<form data-form="password" novalidate>
          ${password('change', 'current', 'Current password')}
          ${field('change', 'password', 'New password', 'type="password" autocomplete="new-password" minlength="12" required', '12 characters or more; other sessions end')}
          <p class="ac-error" role="alert"></p>
          <button class="mq-btn mq-btn--primary" type="submit">Change password</button></form>`)}
        ${panel('Sessions', sessionTable(sessions || []))}
        ${panel('Two-factor authentication', twoFactor(account), status(account.secondFactor))}`);
      wire(wrap, account);
    },
  });

  function sessionTable(list) {
    if (!list.length) return MQ.empty('No sessions', '', 'lock');
    return html`<table class="ac-sessions"><thead><tr><th>Browser</th><th>Address</th><th>Signed in</th><th>Last used</th><th><span class="sr">Actions</span></th></tr></thead><tbody>
      ${list.map(s => html`<tr><td class="ac-browser" title="${s.browser}">${s.browser || 'Unknown browser'}${s.current ? html` <span class="mq-badge" data-tone="info">This browser</span>` : ''}</td>
        <td class="mono">${s.address || ''}</td><td>${fmt.datetime(s.startedAt)}</td><td>${fmt.rel(s.seenAt)}</td>
        <td>${s.current ? html`<button class="mq-btn mq-btn--sm" type="button" data-signout>Sign out</button>` : html`<button class="mq-btn mq-btn--sm" type="button" data-end="${s.id}">End session</button>`}</td></tr>`)}
    </tbody></table>`;
  }

  function twoFactor(account) {
    if (!account.secondFactor) {
      return html`<form data-form="begin" novalidate>${password('begin')}<p class="ac-error" role="alert"></p><button class="mq-btn mq-btn--primary" type="submit">Turn on</button></form>`;
    }
    return html`${MQ.kv([['Recovery codes left', fmt.num(account.recoveryCodes)]])}
      <form data-form="factor" novalidate>${password('factor')}<p class="ac-error" role="alert"></p>
      <div class="ac-row"><button class="mq-btn" type="submit" data-do="codes">New recovery codes</button><button class="mq-btn mq-btn--danger" type="submit" data-do="off">Turn off</button></div></form>`;
  }

  function codesView(codes) {
    return html`<p>Each code signs in once in place of an authenticator code.</p>
      <ol class="ac-codes">${codes.map(c => html`<li>${c}</li>`)}</ol>
      <div class="ac-row"><button class="mq-btn" type="button" data-copy="${codes.join('\n')}" data-copied="Recovery codes">${icon('copy', 'mq-icon--sm')}Copy codes</button><button class="mq-btn mq-btn--primary" type="button" data-done>Done</button></div>`;
  }

  /* A form's answer: its error line on a refusal, else `then` with the answer's data. */
  async function submit(form, method, path, body, then) {
    const error = $('.ac-error', form);
    const buttons = [...form.querySelectorAll('button')];
    error.textContent = '';
    buttons.forEach(b => { b.disabled = true; });
    const r = await MQ.send(method, path, body);
    buttons.forEach(b => { b.disabled = false; });
    if (r.status === 401) { location.reload(); return; }
    if (!r.ok) { error.textContent = r.data?.detail || r.data?.title || "Couldn't save"; return; }
    then(r.data);
  }

  function wire(wrap, account) {
    const values = form => Object.fromEntries(new FormData(form));
    $('[data-form="password"]', wrap).addEventListener('submit', e => {
      e.preventDefault();
      const form = e.currentTarget; const v = values(form);
      submit(form, 'PUT', '/account/password', { current: v.current, password: v.password }, d => {
        form.reset();
        MQ.toast(d.sessionsEnded ? `Password changed, ${MQ.plural(d.sessionsEnded, 'other session')} ended` : 'Password changed', 'ok');
        setTimeout(() => location.reload(), 600);
      });
    });
    wrap.addEventListener('click', async e => {
      if (e.target.closest('[data-signout]')) { MQ.signOut(); return; }
      const end = e.target.closest('[data-end]');
      if (end) {
        end.disabled = true;
        const r = await MQ.send('DELETE', `/account/sessions/${encodeURIComponent(end.dataset.end)}`);
        if (r.ok || r.status === 404) { end.closest('tr').remove(); MQ.toast('Session ended', 'ok'); } else { end.disabled = false; MQ.toast(r.data?.detail || "Couldn't end session", 'bad'); }
      }
      if (e.target.closest('[data-done]')) location.reload();
    });
    const begin = $('[data-form="begin"]', wrap);
    begin?.addEventListener('submit', e => {
      e.preventDefault();
      submit(begin, 'POST', '/account/second-factor', { password: values(begin).password }, key => {
        const body = begin.closest('.mq-panel-body');
        body.innerHTML = String(html`<p>Add this key to an authenticator app, then enter the code it shows.</p>
          <div class="ac-key" aria-label="Key">${key.key.replace(/(.{4})/g, '$1 ').trim()}</div>
          <div class="ac-row"><a class="mq-btn mq-btn--sm" href="${key.link}">${icon('external', 'mq-icon--sm')}Open in authenticator app</a><button class="mq-btn mq-btn--sm" type="button" data-copy="${key.key}" data-copied="Key">${icon('copy', 'mq-icon--sm')}Copy key</button></div>
          <form data-form="confirm" novalidate>${field('confirm', 'code', 'Code', 'inputmode="numeric" autocomplete="one-time-code" maxlength="6" required')}<p class="ac-error" role="alert"></p><button class="mq-btn mq-btn--primary" type="submit">Turn on</button></form>`);
        const confirm = $('[data-form="confirm"]', body);
        confirm.querySelector('input').focus();
        confirm.addEventListener('submit', ev => {
          ev.preventDefault();
          submit(confirm, 'POST', '/account/second-factor/confirm', { code: values(confirm).code.trim() }, d => {
            body.innerHTML = String(codesView(d.recoveryCodes));
            body.closest('.mq-panel').querySelector('.mq-panel-head .mq-badge')?.replaceWith(MQ.el(status(true)));
            MQ.toast('Two-factor authentication on', 'ok');
          });
        });
      });
    });
    const factor = $('[data-form="factor"]', wrap);
    factor?.addEventListener('submit', e => {
      e.preventDefault();
      const which = e.submitter?.dataset.do;
      const pw = values(factor).password;
      if (which === 'off') {
        submit(factor, 'DELETE', '/account/second-factor', { password: pw }, () => { MQ.toast('Two-factor authentication off', 'ok'); setTimeout(() => location.reload(), 600); });
      } else {
        submit(factor, 'POST', '/account/recovery-codes', { password: pw }, d => {
          factor.closest('.mq-panel-body').innerHTML = String(codesView(d.recoveryCodes));
        });
      }
    });
    void account;
  }
})();
