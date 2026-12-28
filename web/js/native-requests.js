/* Requests fulfilled by Singularr: a viewer's request on a Native library. The owner
   approves it (its scope monitored, searched at once) or declines it with a reason the viewer
   reads; one that holds or failed is searched again or retried under the same request. Its
   state is the one the viewer reads in My requests. */
(() => {
  'use strict';
  const { html, $ } = MQ;
  const path = '/requests/intents';
  const states = {
    requested: 'Requested', approved: 'Approved', downloading: 'Downloading', importing: 'Importing',
    available: 'Available', removed: 'No longer available', missing: 'No longer available', declined: 'Declined', failed: 'Failed',
  };
  const enabled = () => MQ.live && MQ.caller?.kind === 'owner';
  const positive = n => Number.isSafeInteger(n) && n > 0;
  const code = (s, e) => 'S' + String(s).padStart(2, '0') + 'E' + String(e).padStart(2, '0');
  const actions = state => ({
    approve: state === 'requested', decline: state === 'requested',
    search: state === 'approved' || state === 'failed', retry: state === 'failed',
  });
  function mapped(i) {
    if (!positive(i?.id) || !positive(i.tmdb_id) || !['movie', 'show'].includes(i.kind)
        || !Object.hasOwn(states, i.nativeState)) return null;
    /* The scope the owner decided on once decided, else the one asked; a request the season limit trimmed keeps the
       rules' reason. */
    const scope = Array.isArray(i.nativeSeasons) ? i.nativeSeasons : i.seasons;
    const seasons = Array.isArray(scope) ? scope.filter(n => Number.isInteger(n) && n >= 0) : [];
    const gate = i.outcome?.gate;
    const trimmed = gate?.result === 'trim' && typeof gate.reason === 'string' ? gate.reason : typeof i.trimmed === 'string' ? i.trimmed : '';
    const episode = i.kind === 'show' && seasons.length === 1 && positive(i.episode_number) ? i.episode_number : null;
    return {
      id: 'native-' + i.id, nativeId: i.id, kind: i.kind,
      target: i.is4k === true ? '4K' : 'HD', chooseLibrary: i.chooseLibrary === true,
      destination: typeof i.destination === 'string' ? i.destination : '',
      managerChoice: i.managerChoice === true, tmdbId: i.tmdb_id, season: seasons[0], episode,
      intakeFailed: i.nativeState === 'failed' && i.state === 'failed' && !Array.isArray(i.nativeSeasons),
      title: { id: i.kind + '-' + i.tmdb_id, kind: i.kind, title: i.title || (i.kind === 'show' ? 'Show ' : 'Movie ') + i.tmdb_id, year: i.year },
      by: { name: i.requested_by }, at: i.asked_at, withdrawn: i.withdrawn === true, status: i.withdrawn ? 'declined' : i.nativeState === 'removed' ? 'missing' : i.nativeState, reason: i.withdrawn ? 'Withdrawn by the requester.' : typeof i.nativeReason === 'string' ? i.nativeReason : '', trimmed,
      preference: i.kind === 'movie' && typeof i.preferredEdition === 'string' ? i.preferredEdition : '',
      edition: i.kind === 'movie' && typeof i.nativeEdition === 'string' ? i.nativeEdition : '',
      code: episode ? code(seasons[0], episode) : '',
      what: i.kind !== 'show' ? undefined : episode ? { type: 'episodes', items: [{ season: seasons[0], episodes: [episode] }] } : { type: 'seasons', seasons },
    };
  }
  function list(changed) {
    const rows = new Map();
    let page = 0, total = null, busy = false, error = false, loaded = 0, retryFirst = false;
    async function more(first = false) {
      const next = first ? 1 : page + 1;
      if (busy || (!first && total !== null && loaded >= total)) return;
      busy = true; error = false; changed();
      try {
        const j = await MQ.fetchJson(path + '?scope=native&per_page=100&page=' + next, { tries: 1 });
        if (!Array.isArray(j.items) || j.page !== next || !Number.isSafeInteger(j.total) || j.total < 0) throw new Error();
        if (first) { rows.clear(); loaded = 0; }
        for (const item of j.items) {
          const row = mapped(item);
          if (row) rows.set(row.id, row);
        }
        page = next; loaded += j.items.length; total = j.items.length ? j.total : loaded;
      } catch { error = true; retryFirst = first; }
      finally { busy = false; changed(); }
    }
    function controls(host) {
      if (!host) return;
      host.innerHTML = String(html`<span role="status">${error ? 'Couldn’t load viewer requests' : busy ? 'Loading viewer requests…' : total > loaded ? 'Loaded ' + loaded + ' of ' + total + ' viewer requests' : ''}</span>
        ${!busy && (error || total > loaded) ? html`<button type="button" class="mq-btn mq-btn--sm" data-native-older>${error ? 'Retry' : 'Load older requests'}</button>` : ''}`);
      $('[data-native-older]', host)?.addEventListener('click', () => more(error && retryFirst));
    }
    return { rows, more, controls };
  }
  const label = state => states[state] || 'Unknown';
  const badge = state => MQ.stateDot(state, label(state));
  const valid = (j, id) => j?.intentId === id && Object.hasOwn(states, j.state)
    && (j.reason === null || j.reason === undefined || typeof j.reason === 'string');
  /* The drawer of one request: its state and reason, and what the owner may do now. */
  function open(row, changed, closed) {
    const id = row.nativeId;
    let busy = false;
    const drawer = MQ.drawer({ title: 'Viewer request', sub: 'Singularr', cls: 'rq-native-drawer',
      body: html`<div data-native-body></div>`, foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Close</button>`,
      canClose: () => !busy, onClose: closed });
    const host = $('[data-native-body]', drawer.el);
    let state = row.status, reason = row.reason;
    let edition = row.edition, choices = null, selected = '';
    let targets = null, chosen = null;
    // Intake failed before approval. No search or import ran for this request.
    const available = () => row.intakeFailed ? {} : actions(state);
    function render(message = '', focus = false) {
      const can = available();
      host.innerHTML = String(html`<section class="rq-native"><header><h3 tabindex="-1">${row.title.title}</h3>
          ${row.code ? html`<span class="ep-scope">${row.code}</span>` : ''}
          <a class="mq-link" href="${MQ.link(row.title.id)}">Open ${row.kind === 'show' ? 'show' : 'movie'}</a></header>
        <p class="rq-native-target" data-native-target>${row.target || 'HD'}${row.destination ? ' · ' + row.destination : ''}</p>
        <div class="rq-native-state">${row.withdrawn ? MQ.stateDot('declined', 'Withdrawn') : badge(state)}${reason ? html`<p data-native-reason>${reason}</p>` : ''}</div>
        ${row.what?.type === 'seasons' ? html`<p data-native-scope>${row.what.seasons.length === 1 ? 'Season' : 'Seasons'} ${row.what.seasons.join(', ')}</p>` : ''}
        ${row.trimmed ? html`<p data-native-trim>${row.trimmed}</p>` : ''}
        ${can.approve && row.chooseLibrary ? html`<div class="rq-edition">
          <label for="rq-native-library">Destination library</label>
          <select class="mq-input" id="rq-native-library" disabled aria-describedby="rq-target-help"><option value="">Choose a library</option></select>
          <small id="rq-target-help" class="faint" role="status">Checking destinations…</small>
        </div>` : ''}
        ${row.preference ? html`<p class="rq-edition">Viewer prefers <strong>${row.preference}</strong>. ${can.approve ? 'Choose the edition to approve below.' : ''}</p>` : ''}
        ${can.approve && row.kind === 'movie' ? html`<div class="rq-edition">
          <label for="rq-native-edition">Movie edition</label>
          <select class="mq-input" id="rq-native-edition" disabled aria-describedby="rq-edition-help"><option value="">Any edition</option></select>
          <small id="rq-edition-help" class="faint" role="status">Loading editions…</small>
        </div>` : edition ? html`<p class="rq-edition">Movie edition <strong data-native-edition>${edition}</strong></p>` : row.preference && !row.intakeFailed && state !== 'declined' ? html`<p class="rq-edition">Owner approved <strong data-native-edition>Any edition</strong></p>` : ''}
        <div data-deliveries></div>
        ${can.retry && MQ.delivery?.enabled() ? html`<dl class="rq-guidance" id="request-retry-hint">
          <dt>Retry request</dt><dd>Recheck a failed import or start a new search.</dd>
          <dt>Search again</dt><dd>Look for another release.</dd>
          <dt>Retry import</dt><dd>Check the same download in Download history.</dd>
        </dl>` : ''}
        <div class="rq-native-acts">
          ${can.approve ? html`<button type="button" class="mq-btn mq-btn--primary" data-native-act="approve">Approve</button>` : ''}
          ${can.retry ? html`<button type="button" class="mq-btn" data-native-act="retry">Retry request</button>` : ''}
          ${can.search ? html`<button type="button" class="mq-btn" data-native-act="search">Search again</button>` : ''}
        </div>
        ${can.decline ? html`<div class="rq-native-decline"><label for="rq-native-reason">Reason</label>
          <textarea id="rq-native-reason" class="mq-input" maxlength="500" rows="2"></textarea>
          <button type="button" class="mq-btn" data-native-act="decline" disabled>Decline</button></div>` : ''}
        <p role="status" aria-live="polite" data-native-note tabindex="-1">${message}</p></section>`);
      if ($('#request-retry-hint', host)) {
        for (const button of host.querySelectorAll('.rq-native-acts button')) button.setAttribute('aria-describedby', 'request-retry-hint');
      }
      MQ.delivery?.attach($('[data-deliveries]', host), {intent:id});
      showEditions();
      showTargets();
      const text = $('#rq-native-reason', host);
      text?.addEventListener('input', () => { $('[data-native-act="decline"]', host).disabled = !text.value.trim(); });
      if (focus) (message ? $('[data-native-note]', host) : $('h3', host)).focus();
    }
    // Populate the field in place. A late response must not replace the
    // owner's reason for declining or change a decision already in flight.
    function showEditions() {
      const select = $('#rq-native-edition', host);
      if (!select || !choices || busy || !host.isConnected) return;
      for (const item of choices) select.add(new Option(item.label, item.key));
      select.value = selected;
      select.disabled = !choices.length;
      select.addEventListener('change', () => { selected = select.value; });
      $('#rq-edition-help', host).textContent = choices.length
        ? 'Choose a specific cut to request only that edition.'
        : 'Couldn’t load editions. Approval will allow any edition.';
    }
    async function loadEditions() {
      try {
        const rules = await MQ.fetchJson('/rules', { tries: 1 });
        choices = rules.editions.filter(e => typeof e?.key === 'string' && e.key && typeof e.label === 'string' && e.label);
      } catch { choices = []; }
      showEditions();
    }
    function showTargets() {
      const select = $('#rq-native-library', host);
      if (!select || !host.isConnected || busy) return;
      const button = $('[data-native-act="approve"]', host);
      button.disabled = !chosen;
      if (!targets) return;
      const help = $('#rq-target-help', host);
      const ready = targets.filter(item => item.ready);
      for (const item of ready) {
        const duplicate = ready.some(other => other !== item && other.name === item.name);
        select.add(new Option(duplicate ? item.name + ' (' + item.library + ')' : item.name, item.library));
      }
      select.value = chosen?.library || '';
      select.disabled = !ready.length;
      help.textContent = ready.length ? 'Only verified destinations are listed.' :
        targets[0]?.problems?.[0]?.next || 'Check library setup and run the storage check again.';
      select.addEventListener('change', () => {
        chosen = ready.find(item => item.library === select.value);
        button.disabled = !chosen;
        help.textContent = chosen ? chosen.profile + ' · ' + row.target : 'Choose a destination before approval.';
      });
    }
    async function loadTargets() {
      try {
        const list = await MQ.fetchJson('/requests/targets', { tries: 1 });
        targets = list.filter(item => item?.kind === row.kind && item.quality === row.target.toLowerCase());
      } catch { targets = []; }
      showTargets();
    }
    async function act(action) {
      if (busy || !available()[action]) return;
      const body = action === 'decline' ? { reason: $('#rq-native-reason', host)?.value.trim() || '' } : undefined;
      if (action === 'decline' && !body.reason) return;
      busy = true;
      const params = new URLSearchParams();
      if (action === 'approve' && selected) {
        params.set('edition', selected);
        params.set('editionLabel', choices.find(e => e.key === selected).label);
      }
      if (action === 'approve' && chosen) {
        params.set('library', chosen.library);
        params.set('revision', chosen.revision);
      }
      const query = params.size ? '?' + params : '';
      for (const control of host.querySelectorAll('button, textarea, select')) control.disabled = true;
      for (const close of drawer.el.querySelectorAll('[data-close]')) close.disabled = true;
      $('[data-native-note]', host).textContent = 'Sending…';
      const r = await MQ.send('POST', path + '/' + id + '/' + action + query, body, AbortSignal.timeout(45000), { redirect: 'error', mode: 'same-origin' });
      busy = false;
      if (!host.isConnected) return;
      for (const close of drawer.el.querySelectorAll('[data-close]')) close.disabled = false;
      if (!r.ok || !valid(r.data, id)) {
        if (action === 'approve' && row.chooseLibrary) { targets = null; chosen = null; loadTargets(); }
        render(r.data?.detail || (r.status === 409 ? 'Request changed' : 'Couldn’t confirm the change'), true);
        return;
      }
      state = r.data.state; reason = r.data.reason || '';
      if (row.kind === 'movie' && typeof r.data.edition === 'string') edition = r.data.edition;
      if (action === 'approve' && chosen) row = { ...row, destination: chosen.name };
      changed({ ...row, status: state, reason, edition });
      render(label(state), true);
    }
    host.addEventListener('click', e => {
      const b = e.target.closest('[data-native-act]'); if (b && !b.disabled) act(b.dataset.nativeAct);
    });
    render();
    if (available().approve && row.kind === 'movie') loadEditions();
    if (available().approve && row.chooseLibrary) loadTargets();
  }
  MQ.nativeRequests = { enabled, list, mapped, label, badge, open };
})();
