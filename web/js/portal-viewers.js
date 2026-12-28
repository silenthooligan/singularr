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
    && typeof v.allowed === 'boolean' && ['native', 'seerr', 'plex'].includes(v.source)
    && (v.autoApprove === undefined || typeof v.autoApprove === 'boolean');
  const access = viewer => viewer.allowed ? 'Allowed' : 'Revoked';
  const individualApproval = viewer => viewer.autoApprove ? 'Automatic' : 'Manual';
  const source = viewer => viewer.source === 'native' ? 'Managed by owner' :
    viewer.source === 'plex' ? 'Plex share' : 'Synced from Seerr';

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

  const validPolicy = p => p && Number.isSafeInteger(p.revision) && p.revision > 0
    && Number.isSafeInteger(p.connectionRevision) && Number.isSafeInteger(p.inherited)
    && ['singularrOnly','autoEnroll','active'].every(k => typeof p[k] === 'boolean')
    && (!p.autoEnroll || p.singularrOnly) && (!p.active || p.autoEnroll);
  const modeOf = p => p.autoEnroll ? 'shared' : p.singularrOnly ? 'manual' : 'linked';

  const serverLabel = p => p.server + ' (Plex machine ' + p.machine + ')';

  function policyChoices(p) {
    const mode = modeOf(p);
    const available = !!(p.server && p.machine);
    const button = (value, label, detail, disabled = false) => html`<button type="button"
      data-mode="${value}" aria-pressed="${mode === value}" ${MQ.raw(disabled ? 'disabled' : '')}>
      <b>${label}</b><span>${detail}</span>
      <strong>${disabled ? 'Sync Plex first' : mode === value && (value !== 'shared' || p.active) ? 'Current' :
        value === 'shared' && mode === value ? 'Verify server' : 'Review change'}</strong></button>`;
    return html`<div class="rq-policy-head"><h3>Who handles new requests?</h3>
      <span>${p.singularrOnly ? 'Singularr only' : 'Seerr when linked'}</span></div>
      <div class="rq-modes">
      ${button('shared', 'Singularr · Plex shares', 'Enroll viewers who sign in with access to this Plex server. Requests start with manual review unless household rules are active.', !available)}
      ${button('manual', 'Singularr · Invited viewers', 'Allow each Plex account yourself. Singularr handles requests without forwarding to Seerr.')}
      ${button('linked', 'Seerr when linked', 'Include synced Seerr accounts. Existing permissions control forwarding. Other viewers use Singularr.')}
      </div>
      <p class="rq-access-scope">${!available ? 'Connect Plex and sync a movie or series library to enable automatic enrollment.' :
        p.active ? 'Automatic enrollment is on for ' + serverLabel(p) + '. Sign-in checks the share every time. Shared sessions last up to one hour. Revoke access in People to block someone immediately.' :
        p.autoEnroll ? 'Automatic enrollment is paused. Verify ' + serverLabel(p) + ' before continuing.' :
        'Automatic enrollment is off. Review Plex shares to enable it for ' + serverLabel(p) + '.'}</p>`;
  }

  function viewerSteps(url, p) {
    return html`<section class="mq-panel rq-steps" aria-label="Plex sign-in setup">
      ${url ? html`<div class="rq-portal-address">
        <a class="mq-link" href="${url}" target="_blank" rel="noopener noreferrer">${MQ.icon('external')}${url}</a>
        <button type="button" class="mq-btn mq-btn--sm" data-copy-portal>${MQ.icon('copy','mq-icon--sm')}Copy portal link</button></div>` :
        html`<p class="rq-no-portal"><strong>Check the portal address</strong> Set <code>SINGULARR_REQUESTS_PUBLIC_URL</code> to the separate HTTPS viewer site in both services. Recreate them and verify Plex sign-in before sharing.</p>`}
      <ol>
        <li><b>Share the portal</b><p>Send the Requests link to a viewer. They choose <strong>Sign in with Plex</strong> using their own account.</p></li>
        ${p?.active ? html`<li><b>Plex verifies the share</b><p>Shared viewers enter automatically. A block always takes priority. Individual grants keep their own access.</p></li>` :
          html`<li><b>Allow their account</b><p>If access is needed, ask for the numeric Plex account ID shown after sign-in. Verify the ID and enter it in People.</p></li>`}
        <li><b>Try one request</b><p>Ask for one movie or episode. Check the selected library and follow delivery in My requests.</p></li>
      </ol>
      ${p?.singularrOnly ? '' : html`<p class="rq-access-scope">To keep an individual grant when leaving Seerr, choose <strong>Keep access without Seerr</strong> in People.</p>`}
    </section>`;
  }

  MQ.portalViewers = function (view, peopleOnly = false, settingsOnly = false, onPeople = null) {
    const desktop = matchMedia('(min-width: 901px)').matches;
    const url = portalAddress();
    const panel = MQ.el(html`<section class="rq-access" aria-labelledby="rq-access-heading">
      <header><h2 id="rq-access-heading">Viewer access</h2><p>Choose who can sign in to Requests with Plex.</p></header>
      ${desktop ? html`<section class="mq-panel rq-policy" data-policy aria-label="Request routing">Checking viewer settings…</section>
        <div data-steps>${viewerSteps(url)}</div>` : ''}
      <form class="mq-panel rq-admit">
        <div><h3>${desktop ? 'Manage a Plex account' : 'Allow a viewer'}</h3><p id="rq-id-help">${desktop ? 'Enter the numeric Plex account ID to allow or block a viewer, even after sign-out. An individual grant stays active if their Plex share ends.' :
          html`Ask the viewer to sign in${url ? html` at <a class="mq-link" href="${url}">the Requests portal</a>` : ' to the Requests portal'}. They can then send you their Plex account ID.`} </p></div>
        <div class="rq-admit-fields">
          <label>Plex account ID<input class="mq-input" name="plexId" inputmode="numeric" pattern="[1-9][0-9]{0,18}" maxlength="19" required aria-describedby="rq-id-help" autocomplete="off"></label>
          <label>Display name (optional)<input class="mq-input" name="displayName" maxlength="120" autocomplete="off"></label>
          <button class="mq-btn mq-btn--primary" type="submit" disabled>Allow viewer</button>
          ${desktop ? html`<button type="button" class="mq-btn" data-block-id disabled>Block by ID</button>` : ''}
        </div>
      </form>
      <div class="rq-access-message"><p role="status" tabindex="-1">Loading viewer access…</p><button type="button" class="mq-btn mq-btn--sm" data-refresh hidden>Refresh viewers</button></div>
      <p id="rq-auto-help">${desktop ? html`<strong>Approval applies to Singularr requests.</strong> ` : ''}With automatic approval, a viewer's requests can add titles to a Singularr library, start monitoring and send downloads without your review. Request rules still apply. The portal allows 10 new requests per viewer in a rolling hour.</p>
      <div data-directory></div></section>`);
    if (settingsOnly) {
      for (const selector of ['.rq-admit', '[data-directory]', '#rq-auto-help', 'header']) $(selector, panel).hidden = true;
      panel.append(MQ.el(html`<a class="mq-link" href="#tab=members">Manage Plex accounts and blocks in People</a>`));
    }
    if (peopleOnly) {
      $('[data-policy]', panel).hidden = true;
      $('[data-steps]', panel).hidden = true;
      $('#rq-access-heading', panel).textContent = 'Plex accounts';
    }
    view.replaceChildren(panel);
    panel.addEventListener('click', e => {
      if (url && e.target.closest('[data-copy-portal]')) MQ.copy(url, 'Portal link');
    });
    const form = $('form', panel);
    const submit = $('[type=submit]', form);
    const block = $('[data-block-id]', form);
    const idInput = form.elements.plexId;
    const nameInput = form.elements.displayName;
    const note = $('[role=status]', panel);
    const refresh = $('[data-refresh]', panel);
    const directory = $('[data-directory]', panel);
    let viewers = new Map(), table = null, busy = false, policy = null;
    const approval = viewer => desktop && viewer.seerrLinked ? 'Seerr' : desktop && !policy ? 'Refresh to check' :
      desktop && policy?.householdRules ? 'Household rules' : individualApproval(viewer);
    const policyHost = $('[data-policy]',panel);
    function renderPolicy(p) {
      if (!policyHost) return;
      policy = validPolicy(p) ? p : null;
      policyHost.innerHTML = String(policy ? policyChoices(policy) :
        html`<p>Viewer settings unavailable. Refresh viewers to check the request route.</p>`);
      $('[data-steps]',panel).innerHTML = String(viewerSteps(url, policy));
    }
    policyHost?.addEventListener('click', async e => {
      const choice = e.target.closest('[data-mode]');
      if (!choice || busy || !policy) return;
      const before = policy;
      const mode = choice.dataset.mode;
      if (mode === modeOf(before) && (mode !== 'shared' || before.active)) return;
      const shared = mode === 'shared';
      const singularr = mode !== 'linked';
      const action = shared ? 'Enable automatic enrollment' : singularr ? 'Use invited viewers' : 'Use linked accounts';
      const effect = singularr ?
        'Singularr will handle new requests. Seerr will no longer grant access or receive new requests. ' +
        (shared ? 'Plex will verify each share on ' + serverLabel(before) + ' at sign-in. Household rules apply when enabled. Otherwise you review shared requests. ' :
          'Only individually allowed viewers will have access. ') :
        'Synced accounts can sign in again. Seerr can receive eligible requests under existing permissions. ';
      if (!await MQ.ask(action + '?', effect + before.inherited + ' synced Seerr accounts have no individual grant. Everyone will sign in again. Individual grants, blocks and approval settings stay in place.', action)) return;
      if (before !== policy || busy || !panel.isConnected) return;
      setBusy(true);
      try {
        const result = await MQ.send('PUT', path + '/policy', {
          revision:before.revision, connectionRevision:before.connectionRevision,
          machine:shared ? before.machine : null, singularrOnly:singularr, autoEnroll:shared,
        });
        if (!panel.isConnected) return;
        if (!result.ok || !validPolicy(result.data) || result.data.revision !== before.revision + 1 ||
            modeOf(result.data) !== mode || (shared && !result.data.active)) {
          renderPolicy(null);
          report(result.data?.detail || 'Change unconfirmed. Refresh viewers before trying again.', true);
          return;
        }
        renderPolicy(result.data);
        viewers.clear();
        updateTable();
      } catch {
        renderPolicy(null);
        report('Change unconfirmed. Refresh viewers before trying again.', true);
        return;
      } finally { setBusy(false); }
      await load();
    });

    function updateTable() {
      const rows = [...viewers.values()];
      onPeople?.(rows);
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
          { key: 'approval', label: desktop ? 'Singularr approval' : 'Approval', value: approval, m: 'sub', render: v => v.allowed && v.source !== 'plex' && (!desktop || (policy && !policy.householdRules && v.source === 'native' && !v.seerrLinked))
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
      if (block) block.disabled = submit.disabled;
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
        const [list, options] = await Promise.all([
          MQ.fetchJson(path, { tries: 1 }),
          desktop ? MQ.fetchJson(path + '/policy', { tries: 1 }).catch(() => null) : null,
        ]);
        if (panel.isConnected) renderPolicy(options);
        if (!Array.isArray(list) || !list.every(validViewer)) throw new Error();
        if (!panel.isConnected) return;
        viewers = new Map(list.map(v => [v.plexAccountId, v]));
        updateTable();
        report('');
      } catch {
        renderPolicy(null);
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
        const body = onlyIfSynced ? { allowed, onlyIfSynced } : autoApprove !== undefined ?
          { allowed, onlyApproval:true, autoApprove } : { allowed, displayName: name || undefined };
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
        if (policy && viewers.get(id)?.source === 'seerr' && viewer.source === 'native') {
          policy.inherited = Math.max(0, policy.inherited - 1);
        }
        viewers.set(id, viewer);
        updateTable();
        report(onlyIfSynced ? viewer.displayName + ' can sign in without Seerr. Check the household rules for request approval. Seerr forwarding is unchanged.' : autoApprove !== undefined
          ? (autoApprove ? 'Automatic approval for ' : 'Manual approval for ') + viewer.displayName
          : 'Access ' + (allowed ? 'allowed' : 'revoked') + ' for ' + viewer.displayName + '.', true);
        if (idInput.value === id) form.reset();
      } finally { setBusy(false); }
    }

    idInput.addEventListener('input', () => idInput.setCustomValidity(''));
    block?.addEventListener('click', async () => {
      const id = idInput.value.trim();
      if (!validId(id)) {
        idInput.setCustomValidity('Enter a positive numeric Plex account ID.');
        idInput.reportValidity();
        return;
      }
      if (!busy && await MQ.ask('Block Plex account ' + id + '?',
        'This signs the account out and prevents sign-in through a Plex share or Seerr. Only a new individual grant can restore access.',
        'Block account', { danger:true })) await save(id, false);
    });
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
          keep.displayName + ' (Plex account ' + keep.plexAccountId + ') will keep portal access even after removal from Seerr. You will manage access here. Household rules apply to Singularr requests when enabled. While linked, eligible requests can still go to Seerr under its existing permissions and approval rules.',
          'Keep access')) await save(keep.plexAccountId, true, undefined, undefined, true);
        return;
      }
      const auto = viewers.get(e.target.closest('[data-auto]')?.dataset.auto);
      if (auto && !busy && (!desktop || (policy && !policy.householdRules))) { await save(auto.plexAccountId, auto.allowed, auto.displayName, !auto.autoApprove); return; }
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
