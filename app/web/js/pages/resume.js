/* Resume: after a restore the workspace is held. Nothing is sent outward and every API key is refused until the owner
   resumes here. The page shows the backup, what waits, every key with its revoke (a key revoked after the backup is
   active again), and the Resume action, which sends back the backup's time the page was given. */
(() => {
  'use strict';
  const { html, fmt, $ } = MQ;
  const panel = (title, body) => html`<section class="mq-panel"><header class="mq-panel-head"><h3>${title}</h3></header><div class="mq-panel-body">${body}</div></section>`;
  const crumbs = [{ label: 'Settings', href: MQ.to('settings') }, { label: 'Resume' }];

  MQ.page({
    id: 'settings', title: 'Resume', holdBanner: false,
    async render(root) {
      const wrap = MQ.el(html`<div class="mq-wrap rs"></div>`);
      root.replaceChildren(wrap);
      wire(wrap);
      await draw(wrap);
    },
  });

  /* The hold as last drawn: the resume sends back its backup's time. */
  let shown = null;

  /* A read that fails throws (MQ.fetchJson), so it is never taken for an answer. In the demo nothing is held. */
  const read = path => (MQ.live ? MQ.fetchJson(path, { tries: 1 }) : Promise.resolve(null));

  /* A failed read draws the failed state with Retry, never "Nothing held" or "No API keys"; Resume is offered only
     once both reads answered. */
  async function draw(wrap) {
    const [held, listed] = await Promise.allSettled([read('/hold'), read('/keys')]);
    shown = null;
    const failed = (e, what) => { wrap.innerHTML = String(html`${MQ.head({ title: 'Resume', crumbs })}${MQ.failed(e, what)}`); };
    if (held.status === 'rejected') { failed(held.reason, 'the hold'); return; }
    const hold = held.value;
    if (!hold?.held) {
      wrap.innerHTML = String(html`${MQ.head({ title: 'Resume', crumbs })}${MQ.empty('Nothing held', '', 'check')}`);
      return;
    }
    if (listed.status === 'rejected') { failed(listed.reason, 'API keys'); return; }
    shown = hold;
    const list = (listed.value?.items || []).slice().sort((a, b) => Number(!!a.revoked_at) - Number(!!b.revoked_at));
    const w = hold.waiting || {};
    wrap.innerHTML = String(html`
      ${MQ.head({ title: 'Resume', crumbs, sub: 'Held after a restore. Nothing is sent and API keys are refused.' })}
      ${panel('Backup', MQ.kv([['Taken', fmt.datetime(hold.backupTakenAt)], ['Held since', fmt.datetime(hold.since)], ['SHA-256', html`<span class="mono rs-digest">${hold.backupSha256}</span>`]]))}
      ${panel('Waiting', MQ.kv([['Acts', fmt.num(w.acts)], ['Notifications', fmt.num(w.notifications)], ['Processing runs', fmt.num(w.runs)], ['API keys', fmt.num(w.keys)]]))}
      ${panel('API keys', html`${MQ.callout('Revoked after the backup', 'A key revoked after the backup was taken is active again. Revoke it here before resuming.', 'warn')}${keyTable(list)}`)}
      ${panel('Viewer access', MQ.callout('Check who can make requests', 'Viewers removed after the backup have access again.', 'warn',
        html`<a class="mq-btn mq-btn--sm" href="${MQ.to('requests', null, { tab: 'viewers' })}">Review viewers</a>`))}
      ${panel('Sign-in', MQ.callout('As of the backup', 'The owner password, two-factor authentication and sign-in settings are the backup\'s. Every session ended.'))}
      <div class="rs-act"><button class="mq-btn mq-btn--primary" type="button" data-resume>Resume</button></div>`);
  }

  function keyTable(list) {
    if (!list.length) return MQ.empty('No API keys', '', 'api');
    return html`<table class="rs-keys"><thead><tr><th>Name</th><th>Key</th><th>Created</th><th>Last used</th><th><span class="sr">Actions</span></th></tr></thead><tbody>
      ${list.map(k => html`<tr><td>${k.name}</td><td class="mono">${k.prefix}</td><td>${fmt.datetime(k.created_at)}</td><td>${k.last_used ? fmt.datetime(k.last_used) : 'Never'}</td>
        <td>${k.revoked_at ? html`<span class="tone-bad">Revoked ${fmt.datetime(k.revoked_at)}</span>` : html`<button type="button" class="mq-btn mq-btn--sm mq-btn--ghost mq-btn--danger" data-revoke="${k.id}" data-name="${k.name}">Revoke</button>`}</td></tr>`)}
    </tbody></table>`;
  }

  function wire(wrap) {
    wrap.addEventListener('click', async e => {
      /* Retry after a failed read; Sign in (an expired session) reloads through the gate in core.js. */
      if (e.target.closest('[data-retry]:not([data-signin])')) { await draw(wrap); return; }
      const revoke = e.target.closest('[data-revoke]');
      if (revoke) {
        if (!await MQ.ask(`Revoke ${revoke.dataset.name}?`, 'Calls with this key will fail.', 'Revoke key', { danger: true })) return;
        const r = await MQ.send('DELETE', `/keys/${encodeURIComponent(revoke.dataset.revoke)}`);
        if (!r.ok) { MQ.toast(r.data?.detail || "Couldn't revoke key", 'bad'); return; }
        MQ.toast(html`<b>${revoke.dataset.name}</b> revoked`, 'ok');
        await draw(wrap);
        return;
      }
      if (!e.target.closest('[data-resume]') || !shown) return;
      if (!await MQ.ask('Resume sending?', 'Waiting acts and notifications go out, and API keys work again.', 'Resume')) return;
      const r = await MQ.send('POST', '/hold/resume', { backupTakenAt: shown.backupTakenAt });
      if (r.status === 401) { location.reload(); return; }
      if (!r.ok) { MQ.toast(r.data?.detail || "Couldn't resume", 'bad'); await draw(wrap); return; }
      MQ.toast('Resumed', 'ok');
      $('.mq-hold')?.remove();
      await draw(wrap);
    });
  }
})();
