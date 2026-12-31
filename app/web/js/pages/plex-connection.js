/* The human owner's effective Plex connection. A write receipt establishes configuration.
   A separate read-only probe establishes reachability. Library names come from the owner index. */
(() => {
  'use strict';
  const { $, $$, html, icon } = MQ;
  const path = '/integrations/plex/connection';
  const available = () => MQ.live && MQ.caller?.kind === 'owner';
  const validView = v => v && ['deployment', 'saved', 'none'].includes(v.source)
    && typeof v.integrationId === 'string' && v.integrationId.length > 0
    && (v.url === null || typeof v.url === 'string') && typeof v.configured === 'boolean'
    && typeof v.tokenSet === 'boolean' && typeof v.editable === 'boolean'
    && Number.isSafeInteger(v.revision) && v.revision >= 0;
  async function read() {
    if (!available()) return null;
    try {
      const view = await MQ.fetchJson(path, { tries: 1 });
      if (!validView(view)) throw new Error('Invalid connection receipt');
      return view;
    } catch (e) {
      if (e.status === 404 || e.status === 405) return null;
      throw e;
    }
  }
  const libraryKinds = { movie: 'Movies', show: 'Shows', music: 'Music', homevideo: 'Home video', photo: 'Photos' };
  const matchingSections = (rows, view) => view?.configured
    ? rows.filter(l => typeof l.plexKey === 'string' && l.plexKey && l.id === view.integrationId + '-' + l.plexKey && l.name)
    : [];
  const proofKey = v => JSON.stringify([v.integrationId, v.source, v.revision, v.url]);
  const proofs = new Map();
  const sessionKey = () => 'mq:plex:last-test:' + (MQ.caller?.name || '');
  function remember(v, result) {
    proofs.set(proofKey(v), result);
    if (v.source !== 'saved') return;
    // Only a database-backed revision identifies the same credential after page navigation.
    try { sessionStorage.setItem(sessionKey(), JSON.stringify([v.integrationId, v.revision, result])); }
    catch { /* The current page can still use its in-memory result. */ }
  }
  function proof(v) {
    const key = proofKey(v);
    if (proofs.has(key)) return proofs.get(key);
    if (v.source === 'saved') {
      try {
        const [id, revision, result] = JSON.parse(sessionStorage.getItem(sessionKey()) || '[]');
        if (id === v.integrationId && revision === v.revision && (result === null || typeof result === 'boolean')) return result;
      } catch { /* Storage can be disabled by the browser. */ }
    }
    return undefined;
  }
  const safeUrl = value => {
    try {
      const u = new URL(value);
      return ['https:', 'http:'].includes(u.protocol) && !u.username && !u.password && !u.search && !u.hash
        ? u.href.replace(/\/+$/, '') : null;
    } catch { return null; }
  };
  async function verify(view) {
    const r = await MQ.send('POST', '/integrations/' + encodeURIComponent(view.integrationId) + '/test', undefined, AbortSignal.timeout(20000));
    const latest = await read().catch(() => null);
    if (!latest) { remember(view, null); return { latest, message: 'Could not confirm which connection was tested. Reload the saved connection.' }; }
    if (proofKey(latest) !== proofKey(view)) return { latest, message: 'The connection changed during verification. Test the current connection again.' };
    if (r.ok && r.data?.ok === false && r.data.detail === 'The saved Plex connection is unavailable or still being applied.') {
      remember(view, null);
      return { latest, ok: null, message: 'Singularr could not apply the saved connection yet. Retry verification after the service is ready.' };
    }
    const ok = r.ok && typeof r.data?.ok === 'boolean' ? r.data.ok : null;
    remember(view, ok);
    return { latest, ok, message: ok === true ? 'Plex responded to the connection test.' : ok === false
      ? 'Plex failed the test. Check the server address, token and network access.' : 'The test returned no confirmation. Try the connection test again.' };
  }
  let serial = 0;
  function editor(host, initial, { name = 'Plex', onChange = () => {}, pins = [] } = {}) {
    let view = initial, busy = false, uncertain = false;
    const id = 'pc-' + ++serial;
    const find = which => $('[data-pc-' + which + ']', host);
    const editable = () => view.editable && view.source !== 'deployment';
    const dirty = () => !!(find('url') && (find('url').value.trim() !== (view.url || '') || find('token').value));
    function say(text) { find('note').textContent = text; }
    function render(note = '', focus = '') {
      const tested = proof(view);
      const status = !view.configured ? (view.source === 'deployment' ? 'Incomplete configuration' : 'Awaiting connection')
        : tested === true ? 'Connection verified' : tested === false ? 'Connection test failed' : 'Awaiting verification';
      const source = view.source === 'deployment' ? 'Deployment managed' : view.source === 'saved' ? 'Saved in Singularr' : 'Media server';
      host.innerHTML = String(html`<section class="pc-panel" aria-labelledby="${id}-heading">
        <header class="pc-head"><span class="pc-mark" aria-hidden="true">${icon('plug')}</span><div><h2 id="${id}-heading" tabindex="-1">${name}</h2><p>${source}</p></div><strong data-pc-status data-tone="${tested === false ? 'bad' : tested === true ? 'ok' : 'info'}">${status}</strong></header>
        ${editable() ? html`<form data-pc-form novalidate autocomplete="off">
          <div class="pc-field"><label for="${id}-url">Server address</label>
            <input class="mq-input" id="${id}-url" data-pc-url type="url" autocomplete="off" autocapitalize="off" spellcheck="false" placeholder="http://plex:32400" value="${view.url || ''}" aria-describedby="${id}-url-help ${id}-url-error">
            <small id="${id}-url-help">Use the address your Singularr server can reach.</small><small id="${id}-url-error" data-pc-url-error></small></div>
          <div class="pc-field"><label for="${id}-token">Plex token</label>
            <input class="mq-input" id="${id}-token" data-pc-token type="password" autocomplete="new-password" autocapitalize="off" spellcheck="false" aria-describedby="${id}-token-help ${id}-token-error">
            <small id="${id}-token-help">${view.tokenSet ? 'Leave blank to keep the saved token at this address. Enter a new token when changing servers.' : 'Use a Plex token with access to this server.'} <a class="mq-link" href="https://support.plex.tv/articles/204059436-finding-an-authentication-token-x-plex-token/" target="_blank" rel="noopener noreferrer">Plex token guide</a></small><small id="${id}-token-error" data-pc-token-error></small></div>
          <div class="pc-actions"><button class="mq-btn mq-btn--primary" data-pc-save type="submit">${view.configured ? 'Save changes' : 'Save connection'}</button>
            ${view.source === 'saved' ? html`<button class="mq-btn mq-btn--ghost" data-pc-remove type="button">Disconnect Plex</button>` : ''}</div>
        </form>` : html`<div class="pc-pinned"><p>Your deployment controls the server address and token. Update its configuration and recreate the workspace service to apply changes.</p>
          <dl><div><dt>Server address</dt><dd>${view.url || 'Unavailable from deployment'}</dd></div><div><dt>Plex token</dt><dd>${view.tokenSet ? 'Set in deployment' : 'Missing'}</dd></div>
          ${pins.map(f => html`<div><dt>${f.label}</dt><dd><code>${f.env || f.file}</code></dd></div>`)}</dl></div>`}
        <div class="pc-result" role="status" aria-live="polite"><span data-pc-note>${note}</span></div>
        <button data-pc-reload type="button" class="mq-btn" hidden>Reload saved connection</button>
        ${view.configured ? html`<div class="pc-verify"><div class="pc-check"><button type="button" class="mq-btn" data-pc-test>${icon('bolt','mq-icon--sm')}Test connection</button><small>Verify access using the saved configuration.</small></div>
          <section class="pc-libraries" aria-labelledby="${id}-libraries"><header><h3 id="${id}-libraries">Indexed Plex libraries</h3><button type="button" class="mq-link" data-pc-refresh>Refresh list</button></header><div data-pc-libs aria-live="polite"></div></section></div>` : ''}</section>`);
      sync();
      if (focus) (find(focus) || $('h2', host)).focus();
      if (view.configured) libraries();
    }
    function sync() {
      for (const b of $$('button, input', host)) b.disabled = busy || (uncertain && b !== find('reload'));
      if (!busy && !uncertain) {
        if (find('save')) find('save').disabled = !dirty();
        if (find('test')) find('test').disabled = dirty();
        if (find('remove')) find('remove').disabled = dirty();
      }
      if (find('reload')) find('reload').hidden = !uncertain;
    }
    function setField(field, text) {
      find(field + '-error').textContent = text;
      find(field).setAttribute('aria-invalid', String(!!text));
    }
    function block(message) {
      uncertain = true; busy = false;
      if (find('token')) find('token').value = '';
      say(message); sync(); find('reload').focus();
    }
    async function libraries() {
      const box = find('libs'), btn = find('refresh');
      if (!box || btn.getAttribute('aria-busy') === 'true') return;
      btn.setAttribute('aria-busy', 'true');
      box.textContent = 'Reading the library index…';
      try {
        const data = await MQ.fetchJson('/libraries', { tries: 1 });
        if (!Array.isArray(data?.libraries)) throw new Error();
        const rows = matchingSections(data.libraries, view);
        box.innerHTML = String(rows.length ? html`<ul>${rows.map(l => html`<li><span>${l.name}</span><small>${libraryKinds[l.kind] || l.kind || 'Library'}</small></li>`)}</ul><small>From the last library sync for this integration.</small>`
          : html`<p>No Plex sections indexed yet. Refresh after the next library sync.</p>`);
      } catch { box.textContent = 'Could not read the library index. Use Refresh list to try again.'; }
      finally { btn.removeAttribute('aria-busy'); }
    }
    async function mutate(method) {
      if (busy || uncertain || !editable() || (method === 'PUT' && !dirty())) return;
      const body = { revision: view.revision };
      if (method === 'PUT') {
        body.url = find('url').value.trim();
        const token = find('token').value;
        const normalized = safeUrl(body.url);
        setField('url', normalized ? '' : 'Enter an HTTP or HTTPS server address without credentials, a query or a fragment.');
        const required = !view.tokenSet || normalized !== safeUrl(view.url);
        setField('token', !token && required ? 'Enter a token for this server address.' : '');
        const invalid = $('[aria-invalid="true"]', host);
        if (invalid) { invalid.focus(); return; }
        if (token) body.token = token;
      } else if (!await MQ.ask('Disconnect Plex?', 'Remove the saved server address and token. Plex library and playback updates will stop.', 'Disconnect')) return;
      if (busy || uncertain || !host.isConnected) return;
      busy = true; sync(); say(method === 'PUT' ? 'Saving connection…' : 'Disconnecting…');
      const r = await MQ.send(method, path, body, AbortSignal.timeout(45000), { redirect: 'error', mode: 'same-origin', cache: 'no-store' });
      const replacing = !!body.token || method === 'DELETE';
      delete body.token;
      busy = false;
      if (r.ok && validView(r.data) && r.data.integrationId === view.integrationId
          && (replacing ? r.data.revision > view.revision : r.data.revision >= view.revision)
          && (method === 'DELETE' ? r.data.source === 'none' && !r.data.tokenSet && !r.data.configured
            : r.data.source === 'saved' && r.data.configured && r.data.tokenSet && safeUrl(r.data.url) === safeUrl(body.url))) {
        const changed = proofKey(view) !== proofKey(r.data);
        if (changed) proofs.delete(proofKey(view));
        view = r.data;
        onChange(view); render(method === 'DELETE' ? 'Plex disconnected.' : changed ? 'Saved. Test the connection to verify access.' : 'The saved connection is already current.', method === 'PUT' ? 'test' : 'url'); return;
      }
      if (r.status === 409 && validView(r.data)) {
        view = r.data; onChange(view); render('The connection changed elsewhere. Review the current settings before making another change.', 'url'); return;
      }
      if (r.status === 422 && r.data?.errors && method === 'PUT') {
        if (r.data.errors.url) setField('url', 'This address was rejected. Check its protocol, host and path.');
        if (r.data.errors.token) setField('token', 'Enter the Plex token without spaces or line breaks.');
        say('Changes were not saved. Check the connection fields and try again.'); sync();
        ($('[aria-invalid="true"]', host) || find('url')).focus(); return;
      }
      block(r.status === 502 && r.data?.code === 'singularr.upstream'
        ? 'Settings were saved. The running service is still applying the change. Reload before verifying.'
        : r.status === 403 ? 'Permission or deployment settings changed. Reload to see the current connection.'
        : 'The server did not confirm this change. Reload the saved connection before trying again.');
    }
    async function test() {
      if (busy || uncertain || dirty()) return;
      busy = true; sync(); say('Testing the saved connection…');
      const result = await verify(view);
      if (!result.latest) { block(result.message); return; }
      busy = false;
      if (proofKey(view) !== proofKey(result.latest)) { view = result.latest; onChange(view); }
      render(result.message, 'test');
    }
    host.addEventListener('submit', e => {
      if (e.target.matches('[data-pc-form]')) { e.preventDefault(); mutate('PUT'); }
    });
    host.addEventListener('input', e => {
      if (!e.target.matches('[data-pc-url], [data-pc-token]')) return;
      setField(e.target.matches('[data-pc-url]') ? 'url' : 'token', ''); say(''); sync();
    });
    host.addEventListener('click', async e => {
      if (e.target.closest('[data-pc-test]')) test();
      if (e.target.closest('[data-pc-refresh]')) libraries();
      if (e.target.closest('[data-pc-remove]')) mutate('DELETE');
      if (e.target.closest('[data-pc-reload]') && !busy) {
        busy = true; sync();
        try {
          const latest = await read();
          if (!latest) throw new Error();
          view = latest; uncertain = false; busy = false; onChange(view);
          render('Current configuration reloaded. Review it before making changes.', 'url');
        } catch { block('Still unable to read the saved connection. Try reloading again.'); }
      }
    });
    render();
    return { dirty, pending: () => busy, discard: () => { if (find('token')) find('token').value = ''; if (find('url')) find('url').value = view.url || ''; } };
  }
  function failed(host, retry) {
    host.innerHTML = String(html`<div class="pc-panel"><p role="alert">Could not load the Plex connection. Retry to check the current settings.</p><button class="mq-btn" type="button">Retry Plex connection</button></div>`);
    $('button', host).addEventListener('click', retry);
  }
  MQ.plexConnection = { available, read, editor, failed, proof, verify };
})();
