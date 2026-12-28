/* Owner-only access to the Requests portal. A viewer signs in with the Plex account
   identified here. A viewer set to automatic approval has their requests on a Singularr library
   approved at once; the others wait for the owner. */
(() => {
  'use strict';
  const { $, html } = MQ;
  const path = '/requests/viewers';
  const validId = id => typeof id === 'string' && /^[1-9][0-9]{0,18}$/.test(id)
    && (id.length < 19 || id <= '9223372036854775807');
  const validViewer = v => v && validId(v.plexAccountId) && typeof v.displayName === 'string'
    && typeof v.allowed === 'boolean' && ['native', 'seerr'].includes(v.source)
    && (v.autoApprove === undefined || typeof v.autoApprove === 'boolean');
  const access = viewer => viewer.allowed ? 'Allowed' : 'Revoked';
  const approval = viewer => viewer.autoApprove ? 'Automatic' : 'Manual';
  const source = viewer => viewer.source === 'native' ? 'Managed by owner' : 'Synced from Seerr';

  function portalAddress() {
    const address = MQ.workspace?.portal?.url;
    if (!address) return '';
    try {
      const url = new URL(address);
      // Share only a standalone portal address. Never copy login parameters.
      const host = url.hostname.toLowerCase().replace(/\.$/, '');
      if (url.protocol !== 'https:' || url.origin === location.origin ||
          /(^|\.)localhost$|^127\.|^0\.0\.0\.0$|^\[::1?\]$/.test(host) ||
          url.username || url.password || url.search || url.hash || url.pathname !== '/') return '';
      return url.origin + '/';
    } catch { return ''; }
  }

  function viewerSteps(url) {
    return html`<section class="mq-panel rq-steps" aria-label="Plex sign-in setup">
      ${url ? html`<div class="rq-portal-address">
        <a class="mq-link" href="${url}" target="_blank" rel="noopener noreferrer">${MQ.icon('external')}${url}</a>
        <button type="button" class="mq-btn mq-btn--sm" data-copy-portal>${MQ.icon('copy','mq-icon--sm')}Copy portal link</button></div>` :
        html`<p class="rq-no-portal"><strong>Check the portal address</strong> Set <code>SINGULARR_REQUESTS_PUBLIC_URL</code> to the separate HTTPS viewer site in both services. Recreate them and verify Plex sign-in before sharing.</p>`}
      <ol>
        <li><b>Share the portal</b><p>Send the Requests link to a viewer. They choose <strong>Sign in with Plex</strong> using their own account.</p></li>
        <li><b>Allow their account</b><p>If access is needed, ask for the numeric Plex account ID shown after sign-in. Verify the ID and enter it below.</p></li>
        <li><b>Try one request</b><p>Have them sign in again and request a movie or episode. Check who handles the request before approving it.</p></li>
      </ol>
      <p class="rq-access-scope">Plex sign-in identifies a viewer. Server membership alone does not grant portal access. For each synced viewer you want to keep, choose <strong>Keep access without Seerr</strong> below.</p>
    </section>`;
  }

  MQ.portalViewers = function (view) {
    const desktop = matchMedia('(min-width: 901px)').matches;
    const url = portalAddress();
    const panel = MQ.el(html`<section class="rq-access" aria-labelledby="rq-access-heading">
      <header><h2 id="rq-access-heading">Viewer access</h2><p>Choose who can sign in to Requests with Plex.</p></header>
      ${desktop ? viewerSteps(url) : ''}
      <form class="mq-panel rq-admit">
        <div><h3>Allow a viewer</h3><p id="rq-id-help">${desktop ? 'Only numeric Plex account IDs are accepted. Access and automatic approval are separate.' :
          html`Ask the viewer to sign in${url ? html` at <a class="mq-link" href="${url}">the Requests portal</a>` : ' to the Requests portal'}. They can then send you their Plex account ID.`} </p></div>
        <div class="rq-admit-fields">
          <label>Plex account ID<input class="mq-input" name="plexId" inputmode="numeric" pattern="[1-9][0-9]{0,18}" maxlength="19" required aria-describedby="rq-id-help" autocomplete="off"></label>
          <label>Display name (optional)<input class="mq-input" name="displayName" maxlength="120" autocomplete="off"></label>
          <button class="mq-btn mq-btn--primary" type="submit" disabled>Allow viewer</button>
        </div>
      </form>
      <div class="rq-access-message"><p role="status" tabindex="-1">Loading viewer access…</p><button type="button" class="mq-btn mq-btn--sm" data-refresh hidden>Refresh viewers</button></div>
      <p id="rq-auto-help">${desktop ? html`<strong>Approval applies to Singularr requests.</strong> If forwarding is enabled, Seerr can still handle eligible requests under its own approval rules. ` : ''}With automatic approval, a viewer's requests can add titles to a Singularr library, start monitoring and send downloads without your review. Request rules still apply. The portal allows 10 new requests per viewer in a rolling hour.</p>
      <div data-directory></div></section>`);
    view.replaceChildren(panel);
    $('[data-copy-portal]', panel)?.addEventListener('click', () => MQ.copy(url, 'Portal link'));
    const form = $('form', panel);
    const submit = $('[type=submit]', form);
    const idInput = form.elements.plexId;
    const nameInput = form.elements.displayName;
    const note = $('[role=status]', panel);
    const refresh = $('[data-refresh]', panel);
    const directory = $('[data-directory]', panel);
    let viewers = new Map(), table = null, busy = false;

    function updateTable() {
      const rows = [...viewers.values()];
      if (table) { table.update(rows); return; }
      table = MQ.table(directory, {
        id: 'viewers', rows, rowId: v => v.plexAccountId, noun: 'viewer', pageSize: 25,
        api: 'GET /api/v1/requests/viewers', sort: { key: 'displayName', dir: 'asc' },
        searchPlaceholder: 'Filter viewers', search: v => [v.displayName, v.plexAccountId, access(v), source(v), approval(v)].join(' '),
        facets: [
          { key: 'access', label: 'Access', value: access },
          { key: 'approval', label: 'Approval', value: approval },
          { key: 'source', label: 'Access source', value: source },
        ],
        columns: [
          { key: 'displayName', label: 'Viewer', always: true, m: 'main', render: v => html`<span class="rq-person-cell">${MQ.avatar(v.displayName)}<b>${v.displayName}</b></span>` },
          { key: 'plexAccountId', label: 'Plex account ID', m: 'sub', render: v => html`<span class="rq-access-id">Plex ID </span><span class="mono">${v.plexAccountId}</span>` },
          { key: 'access', label: 'Access', value: access, m: 'side', render: v => MQ.stateDot(v.allowed ? 'ok' : 'ended', access(v)) },
          { key: 'source', label: 'Access source', value: source, m: 'sub', render: v =>
            desktop && v.source === 'seerr' && v.allowed ? html`<span class="rq-inherited">${source(v)}
              <button type="button" class="mq-link" data-keep-viewer="${v.plexAccountId}">Keep access without Seerr</button></span>` : source(v) },
          { key: 'approval', label: desktop ? 'Singularr approval' : 'Approval', value: approval, m: 'sub', render: v => v.allowed && (!desktop || v.source === 'native')
            ? html`<span class="rq-approval">${approval(v)} <button type="button" class="mq-link" aria-describedby="rq-auto-help" data-auto="${v.plexAccountId}">${v.autoApprove ? 'Require approval' : 'Approve automatically'}</button></span>`
            : html`<span class="faint">${approval(v)}</span>` },
          { key: 'manage', label: 'Action', always: true, sort: false, m: 'sub', render: v => html`<button type="button" class="mq-btn mq-btn--sm" data-change="${v.plexAccountId}">${v.allowed ? 'Revoke access' : 'Allow access'}</button>` },
        ],
        empty: { icon: 'users', title: 'No viewers yet', text: 'Allow a Plex account above to give someone access.' },
      });
    }

    function setBusy(value) {
      busy = value;
      submit.disabled = value || !table;
      refresh.disabled = value;
      for (const button of directory.querySelectorAll('[data-change], [data-auto], [data-keep-viewer]')) button.disabled = value;
    }
    function report(message, focus = false) {
      note.textContent = message;
      if (focus) note.focus();
    }
    async function load() {
      if (busy) return;
      setBusy(true);
      report('Loading viewer access…');
      try {
        const list = await MQ.fetchJson(path, { tries: 1 });
        if (!Array.isArray(list) || !list.every(validViewer)) throw new Error();
        if (!panel.isConnected) return;
        viewers = new Map(list.map(v => [v.plexAccountId, v]));
        updateTable();
        report('');
      } catch {
        report('Could not load current viewer access. Refresh to try again.');
      } finally {
        refresh.hidden = false;
        setBusy(false);
      }
    }
    async function save(id, allowed, name, autoApprove, onlyIfSynced = false) {
      if (busy || !panel.isConnected) return;
      setBusy(true);
      report(onlyIfSynced ? 'Keeping viewer access…' : autoApprove !== undefined ? 'Saving approval…' : allowed ? 'Allowing viewer…' : 'Revoking access…');
      try {
        const body = onlyIfSynced ? { allowed, onlyIfSynced } : { allowed, displayName: name || undefined, autoApprove };
        const response = await MQ.send('PUT', path + '/' + id, body);
        if (!panel.isConnected) return;
        const viewer = response.data;
        if (!response.ok || !validViewer(viewer) || viewer.plexAccountId !== id || viewer.allowed !== allowed
            || (onlyIfSynced && (viewer.source !== 'native' || viewer.autoApprove !== false))
            || (autoApprove !== undefined && viewer.autoApprove !== autoApprove)) {
          report(response.ok ? 'The response could not be confirmed. Refresh to check access.' :
            viewer?.detail || 'Could not confirm the change. Refresh to check access.', true);
          return;
        }
        viewers.set(id, viewer);
        updateTable();
        report(onlyIfSynced ? viewer.displayName + ' can sign in without Seerr. Singularr approval is manual. Seerr forwarding is unchanged.' : autoApprove !== undefined
          ? (autoApprove ? 'Automatic approval for ' : 'Manual approval for ') + viewer.displayName
          : 'Access ' + (allowed ? 'allowed' : 'revoked') + ' for ' + viewer.displayName + '.', true);
        if (allowed && idInput.value === id) form.reset();
      } finally { setBusy(false); }
    }

    idInput.addEventListener('input', () => idInput.setCustomValidity(''));
    form.addEventListener('submit', e => {
      e.preventDefault();
      const id = idInput.value.trim();
      if (!validId(id)) {
        idInput.setCustomValidity('Enter the numeric Plex account ID shown by the Requests portal.');
        idInput.reportValidity();
        return;
      }
      if (viewers.get(id)?.allowed) {
        report(desktop && viewers.get(id).source === 'seerr'
          ? 'This account is synced from Seerr. Choose Keep access without Seerr in the viewer list below.'
          : 'This account already has viewer access.', true);
        return;
      }
      save(id, true, nameInput.value.trim() || viewers.get(id)?.displayName);
    });
    directory.addEventListener('click', async e => {
      const keep = viewers.get(e.target.closest('[data-keep-viewer]')?.dataset.keepViewer);
      if (keep && keep.source === 'seerr' && keep.allowed && !busy) {
        if (await MQ.ask('Keep access without Seerr?',
          keep.displayName + ' (Plex account ' + keep.plexAccountId + ') will keep portal access even after removal from Seerr. You will manage access here. Singularr requests need manual approval. While linked, eligible requests can still go to Seerr under its existing permissions and approval rules.',
          'Keep access')) await save(keep.plexAccountId, true, undefined, undefined, true);
        return;
      }
      const auto = viewers.get(e.target.closest('[data-auto]')?.dataset.auto);
      if (auto && !busy) { await save(auto.plexAccountId, auto.allowed, auto.displayName, !auto.autoApprove); return; }
      const button = e.target.closest('[data-change]');
      const viewer = viewers.get(button?.dataset.change);
      if (!viewer || busy) return;
      if (viewer.allowed && !await MQ.ask('Revoke viewer access?',
        viewer.displayName + ' (Plex account ' + viewer.plexAccountId + ') will be signed out of Requests. Their request history will be kept.',
        'Revoke access', { danger: true })) return;
      await save(viewer.plexAccountId, !viewer.allowed, viewer.allowed ? undefined : viewer.displayName);
    });
    refresh.addEventListener('click', load);
    load();
  };
})();
