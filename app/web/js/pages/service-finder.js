/* Finding the services that run already: the server looks at the usual names and ports on the owner's own network
   when this opens, and lists what answered and what a connected service names. Each is connected in its own form,
   with the address filled in. Nothing is saved by looking. */
(() => {
  'use strict';
  const { html, icon, $, $$ } = MQ;
  const desktop = () => matchMedia('(min-width: 901px)').matches;
  const may = () => MQ.live && MQ.caller?.kind === 'owner' && desktop();
  const look = () => MQ.send('POST', '/service-connections/find', undefined, AbortSignal.timeout(30000), { redirect: 'error', cache: 'no-store' });
  /* What the owner has to have at hand for it. */
  function asks(s) {
    const needs = MQ.serviceConnection.fields(s.id).filter(f => f.saved);
    if (!needs.length) return '';
    if (needs.every(f => !f.required)) return s.password ? 'Asks for its user name and password, when it has one' : 'Works without a key unless it asks for one';
    return needs.some(f => f.name === 'password') ? 'Asks for its password' : 'Asks for its API key';
  }

  /** Look for services, and connect them one after the other. onConnected runs after each. */
  function open({ onConnected = () => {}, onAdd } = {}) {
    if (!may()) return;
    const connected = [];
    let said = null, turn = 0;
    const dialog = MQ.dialog({
      title: 'Services on your network', wide: true,
      body: html`<p class="sf-lead">Singularr looks at the usual names and ports on your own network. Nothing is saved until you connect a service.</p>
        <div data-body aria-live="polite"></div>`,
      foot: html`<button type="button" class="mq-btn" data-again>${icon('refresh', 'mq-icon--sm')}Look again</button><span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Done</button>`,
    });
    const root = dialog.el, body = $('[data-body]', root), again = $('[data-again]', root);
    const row = s => html`<li data-found="${s.id}"><div><b>${s.name}</b><code>${s.address}</code>
      <small>${s.namedBy ? `${s.namedBy} uses it at this address` : 'Answered at this address'}${asks(s) ? ` · ${asks(s)}` : ''}</small></div>
      <button type="button" class="mq-btn" data-connect="${s.id}" aria-label="Connect ${s.name}">Connect</button></li>`;
    function draw() {
      const open = [...said.found, ...said.named];
      body.innerHTML = String(html`${connected.length ? html`<section><h3>Connected now</h3><ul class="sf-list">${connected.map(c => html`<li data-connected="${c.id}"><div><b>${icon('check', 'mq-icon--sm')}${c.name}</b>
          <small>${c.guide ? 'It goes on working as before' : 'Ready to use'}</small></div>${c.guide ? html`<a class="mq-btn" href="${c.guide}">Let Singularr do it instead</a>` : ''}</li>`)}</ul></section>` : ''}
        ${said.failed ? MQ.callout('Singularr could not look', said.failed, 'warn')
        : open.length ? html`<section>${connected.length ? html`<h3>Not connected yet</h3>` : ''}<ul class="sf-list">${open.map(row)}</ul></section>`
        : html`<p class="sf-none">${connected.length ? 'Nothing else was found.' : 'Nothing answered at the usual addresses.'} A service at another address can be added by hand.</p>`}
        ${onAdd && !said.failed ? html`<button type="button" class="mq-link" data-by-hand>Add a service by hand</button>` : ''}`);
    }
    async function read() {
      const mine = ++turn;
      again.disabled = true;
      if (!said) body.innerHTML = String(html`<p class="sf-wait" role="status">Looking for services. This takes a few seconds.</p>`);
      const r = await look().catch(() => ({ ok: false }));
      if (!root.isConnected || mine !== turn) return;
      again.disabled = false;
      const good = r.ok && Array.isArray(r.data?.found) && Array.isArray(r.data?.named);
      const known = s => MQ.serviceConnection.handles(s.id);
      said = good ? { found: r.data.found.filter(known), named: r.data.named.filter(known) }
        : { found: [], named: [], failed: r.data?.detail || 'Try again in a moment.' };
      draw();
    }
    root.addEventListener('click', e => {
      if (e.target.closest('[data-again]')) { said = null; read(); return; }
      /* A takeover opens on a page of its own: this is done with. */
      if (e.target.closest('a[href]')) { setTimeout(dialog.close, 0); return; }
      if (e.target.closest('[data-by-hand]')) { dialog.close(); onAdd(); return; }
      const button = e.target.closest('[data-connect]');
      if (!button) return;
      const s = [...said.found, ...said.named].find(x => x.id === button.dataset.connect);
      MQ.serviceConnection.open(s.id, {
        address: s.address, quiet: true,
        onSaved: async view => {
          const guide = MQ.serviceConnection.manages(s.id) && MQ.takeover?.may() ? MQ.to('settings') + MQ.takeover.href(view.id) : '';
          if (guide) MQ.takeover.remember([view.id]);
          connected.push({ id: s.id, name: s.name, guide });
          said = { ...said, found: said.found.filter(x => x.id !== s.id), named: said.named.filter(x => x.id !== s.id) };
          draw();
          ($('[data-connect]', body) || again).focus({ preventScroll: true });
          /* What was just connected may name others. */
          await onConnected(view);
          read();
        },
      });
    });
    read();
  }

  /** The offer to look, for a step of the setup. */
  const offer = () => may() ? html`<div class="sf-offer"><div><b>Do you run some services already?</b><small>Singularr can look for them on your own network. Nothing connects without you.</small></div>
    <button type="button" class="mq-btn" data-find-services>${icon('search', 'mq-icon--sm')}Find services</button></div>` : '';

  MQ.serviceFinder = { may, open, offer };
})();
