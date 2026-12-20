/* Requests fulfilled by Singularr Native: a viewer's request on a Native library. The owner
   approves it (its scope monitored, searched at once) or declines it with a reason the viewer
   reads; one that holds or failed is searched again or retried under the same request. Its
   state is the one the viewer reads in My requests. */
(() => {
  'use strict';
  const { html, $ } = MQ;
  const path = '/requests/intents';
  const states = {
    requested: 'Requested', approved: 'Approved', downloading: 'Downloading', importing: 'Importing',
    available: 'Available', declined: 'Declined', failed: 'Failed',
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
    const trimmed = gate?.result === 'trim' && typeof gate.reason === 'string' ? gate.reason : '';
    const episode = i.kind === 'show' && seasons.length === 1 && positive(i.episode_number) ? i.episode_number : null;
    return {
      id: 'native-' + i.id, nativeId: i.id, kind: i.kind,
      intakeFailed: i.nativeState === 'failed' && i.state === 'failed' && !Array.isArray(i.nativeSeasons),
      title: { id: i.kind + '-' + i.tmdb_id, kind: i.kind, title: i.title || (i.kind === 'show' ? 'Show ' : 'Movie ') + i.tmdb_id, year: i.year },
      by: { name: i.requested_by }, at: i.asked_at, status: i.nativeState, reason: typeof i.nativeReason === 'string' ? i.nativeReason : '', trimmed,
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
    const drawer = MQ.drawer({ title: 'Viewer request', sub: 'Singularr Native', cls: 'rq-native-drawer',
      body: html`<div data-native-body></div>`, foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Close</button>`,
      onClose: closed });
    const host = $('[data-native-body]', drawer.el);
    let state = row.status, reason = row.reason, busy = false;
    // Intake failed before approval. No search or import ran for this request.
    const available = () => row.intakeFailed ? {} : actions(state);
    function render(message = '', focus = false) {
      const can = available();
      host.innerHTML = String(html`<section class="rq-native"><header><h3 tabindex="-1">${row.title.title}</h3>
          ${row.code ? html`<span class="ep-scope">${row.code}</span>` : ''}
          <a class="mq-link" href="${MQ.link(row.title.id)}">Open ${row.kind === 'show' ? 'show' : 'movie'}</a></header>
        <div class="rq-native-state">${badge(state)}${reason ? html`<p data-native-reason>${reason}</p>` : ''}</div>
        ${row.what?.type === 'seasons' ? html`<p data-native-scope>${row.what.seasons.length === 1 ? 'Season' : 'Seasons'} ${row.what.seasons.join(', ')}</p>` : ''}
        ${row.trimmed ? html`<p data-native-trim>${row.trimmed}</p>` : ''}
        <div class="rq-native-acts">
          ${can.approve ? html`<button type="button" class="mq-btn mq-btn--primary" data-native-act="approve">Approve</button>` : ''}
          ${can.search ? html`<button type="button" class="mq-btn" data-native-act="search">Search again</button>` : ''}
          ${can.retry ? html`<button type="button" class="mq-btn" data-native-act="retry">Retry</button>` : ''}
        </div>
        ${can.decline ? html`<div class="rq-native-decline"><label for="rq-native-reason">Reason</label>
          <textarea id="rq-native-reason" class="mq-input" maxlength="500" rows="2"></textarea>
          <button type="button" class="mq-btn" data-native-act="decline" disabled>Decline</button></div>` : ''}
        <p role="status" aria-live="polite" data-native-note tabindex="-1">${message}</p></section>`);
      const text = $('#rq-native-reason', host);
      text?.addEventListener('input', () => { $('[data-native-act="decline"]', host).disabled = !text.value.trim(); });
      if (focus) (message ? $('[data-native-note]', host) : $('h3', host)).focus();
    }
    async function act(action) {
      if (busy || !available()[action]) return;
      const body = action === 'decline' ? { reason: $('#rq-native-reason', host)?.value.trim() || '' } : undefined;
      if (action === 'decline' && !body.reason) return;
      busy = true;
      for (const control of host.querySelectorAll('button, textarea')) control.disabled = true;
      $('[data-native-note]', host).textContent = 'Sending…';
      const r = await MQ.send('POST', path + '/' + id + '/' + action, body, AbortSignal.timeout(45000), { redirect: 'error', mode: 'same-origin' });
      busy = false;
      if (!host.isConnected) return;
      if (!r.ok || !valid(r.data, id)) {
        render(r.data?.detail || (r.status === 409 ? 'Request changed' : 'Couldn’t confirm the change'), true);
        return;
      }
      state = r.data.state; reason = r.data.reason || '';
      changed({ ...row, status: state, reason });
      render(label(state), true);
    }
    host.addEventListener('click', e => {
      const b = e.target.closest('[data-native-act]'); if (b && !b.disabled) act(b.dataset.nativeAct);
    });
    render();
  }
  MQ.nativeRequests = { enabled, list, mapped, label, badge, open };
})();
