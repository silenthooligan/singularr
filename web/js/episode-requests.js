/* Native Plex portal requests carry their own durable episode workflow. Importing a file
   and verifying the same season/episode in Plex are separate operator decisions. */
(() => {
  'use strict';
  const { html, $ } = MQ;
  const path = '/requests/intents';
  const states = {
    requested: ['Awaiting approval', 'warn', 'A viewer requested the episode from Singularr Requests.'],
    approved: ['Approved', 'info', 'Choose a matching download when it is ready for import.'],
    importing: ['Import in progress', 'info', 'The import is being tracked. Plex availability still needs verification.'],
    awaitingPlex: ['Awaiting Plex', 'info', 'The import is recorded. Check whether Plex has indexed this episode.'],
    declined: ['Outside request rules', 'mute', 'This request falls outside the current request rules.'],
    failed: ['Intake failed', 'bad', 'The request could not be processed.'],
    available: ['Available in Plex', 'ok', 'Plex confirmed this season and episode.'],
  };
  const enabled = () => MQ.live && MQ.caller?.kind === 'owner';
  const positive = n => Number.isSafeInteger(n) && n > 0;
  const code = (s, e) => 'S' + String(s).padStart(2, '0') + 'E' + String(e).padStart(2, '0');
  function mapped(i) {
    if (i.kind !== 'show' || !positive(i.id) || !positive(i.tmdb_id) || !positive(i.episode_number)
        || !Array.isArray(i.seasons) || i.seasons.length !== 1 || !Number.isInteger(i.seasons[0]) || i.seasons[0] < 0
        || i.withdrawn || !Object.hasOwn(states, i.episodeState) || (i.nativeState && i.nativeState !== 'requested')) return null;
    const season = i.seasons[0], episode = i.episode_number;
    return {
      id: 'episode-' + i.id, intentId: i.id, season, episode, code: code(season, episode), tmdbId: i.tmdb_id,
      title: { id: 'show-' + i.tmdb_id, kind: 'show', title: i.title || 'Show ' + i.tmdb_id, year: i.year },
      by: { name: i.requested_by }, at: i.asked_at, status: i.episodeState,
      what: { type: 'episodes', items: [{ season, episodes: [episode] }] },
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
        const j = await MQ.fetchJson(path + '?scope=episode&per_page=100&page=' + next, { tries: 1 });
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
      host.innerHTML = String(html`<span role="status">${error ? 'Could not load viewer episode requests.' : busy ? 'Loading viewer episode requests…' : total > loaded ? 'Loaded ' + loaded + ' of ' + total + ' viewer episode requests.' : ''}</span>
        ${!busy && (error || total > loaded) ? html`<button type="button" class="mq-btn mq-btn--sm" data-older>${error ? 'Retry episode requests' : 'Load older episode requests'}</button>` : ''}
        ${!busy && !error && page ? html`<button class="mq-link" type="button" data-refresh-episodes>Refresh episode requests</button>` : ''}`);
      $('[data-older]', host)?.addEventListener('click', () => more(error && retryFirst));
      $('[data-refresh-episodes]', host)?.addEventListener('click', () => more(true));
    }
    return { rows, more, controls };
  }
  const label = state => states[state]?.[0] || 'Status unavailable';
  const badge = state => html`<span class="mq-chip" data-episode-state="${state}">${label(state)}</span>`;
  const route = id => path + '/' + id + '/episode';
  const validChoice = c => c && typeof c.downloadId === 'string' && c.downloadId && typeof c.name === 'string' && c.name
    && typeof c.selection === 'string' && /^[0-9a-f]{64}$/.test(c.selection);
  function valid(j, id, previous) {
    return j?.intentId === id && positive(j.tmdbId) && Number.isInteger(j.season) && j.season >= 0 && positive(j.episode)
      && Object.hasOwn(states, j.state) && Array.isArray(j.candidates)
      && ['approve', 'import', 'verify'].every(k => typeof j.allowed?.[k] === 'boolean')
      && (!previous || (j.tmdbId === previous.tmdbId && j.season === previous.season && j.episode === previous.episode));
  }
  function open(id, original, changed, closed) {
    let sending = false;
    const drawer = MQ.drawer({ title: 'Episode request', sub: 'Singularr Requests', wide: true, cls: 'ep-drawer',
      body: html`<div data-episode-body></div>`, foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Close</button>`,
      canClose: () => !sending, onClose: closed });
    const host = $('[data-episode-body]', drawer.el);
    let detail = null, busy = false;
    const live = () => host.isConnected;
    function failure(message) {
      host.innerHTML = String(html`<p role="alert">${message}</p><button type="button" class="mq-btn" data-read>Reload request</button>`);
      $('[data-read]', host).focus();
    }
    function render(message = '', focus = false) {
      const d = detail, candidates = d.candidates.filter(validChoice);
      const importable = d.state === 'approved' && d.allowed.import && candidates.length;
      host.innerHTML = String(html`<section class="ep-detail"><header><span class="ep-scope">${code(d.season, d.episode)}</span><h3 tabindex="-1">${d.title || original?.title.title || 'Show ' + d.tmdbId}</h3>
          <a class="mq-link" href="${MQ.link('show-' + d.tmdbId)}">Open show</a></header>
        <div class="ep-stage">${d.state === 'requested' && !d.allowed.approve ? html`<strong>Intake review required</strong>` : badge(d.state)}<p>${states[d.state][2]}</p></div>
        ${d.issue ? html`<p class="ep-issue">${d.issue}</p>` : ''}
        ${d.state === 'requested' && d.allowed.approve ? html`<button type="button" class="mq-btn mq-btn--primary" data-action="approve">Approve episode</button>` : ''}
        ${importable ? html`<div class="ep-import"><label for="ep-download">Matching download</label><select id="ep-download" class="mq-select"><option value="">Choose a download</option>${candidates.map((c, index) => html`<option value="${index}">${c.name}</option>`)}</select>
            <button type="button" class="mq-btn mq-btn--primary" data-action="import" disabled>Import episode</button></div>`
          : d.state === 'approved' && !importable && !d.issue ? html`<p>No eligible download is available for this episode.</p>` : ''}
        <div class="ep-actions">${d.allowed.verify ? html`<button type="button" class="mq-btn" data-action="verify">Check Plex availability</button>` : ''}
          <button class="mq-link" type="button" data-read>Refresh request</button></div>
        <p role="status" aria-live="polite" data-ep-note tabindex="-1">${message}</p></section>`);
      const select = $('#ep-download', host);
      select?.addEventListener('change', () => { $('[data-action="import"]', host).disabled = select.value === ''; });
      if (focus) (message ? $('[data-ep-note]', host) : $('h3', host)).focus();
    }
    async function read(focus = false) {
      if (busy) return;
      busy = true;
      host.innerHTML = String(html`<p role="status">Reading the episode request…</p>`);
      try {
        const j = await MQ.fetchJson(route(id), { tries: 1 });
        if (!live()) return;
        if (!valid(j, id, original || detail)) throw new Error();
        detail = j; changed(j); render('', focus);
      } catch { if (live()) failure('Could not read the current episode request.'); }
      finally { busy = false; }
    }
    async function act(action) {
      if (busy || !detail?.allowed[action]) return;
      let body;
      if (action === 'import') {
        const selected = $('#ep-download', host)?.selectedOptions[0];
        if (!selected || selected.value === '') return;
        const candidate = detail.candidates.filter(validChoice)[Number(selected.value)];
        if (!candidate || !await MQ.ask('Import this episode?', 'Import “' + candidate.name + '” for ' + code(detail.season, detail.episode) + '?', 'Confirm import')) return;
        body = { downloadId: candidate.downloadId, selection: candidate.selection };
      }
      if (busy || !live()) return;
      busy = sending = true;
      for (const close of drawer.el.querySelectorAll('[data-close]')) close.disabled = true;
      for (const control of host.querySelectorAll('button, select')) control.disabled = true;
      $('[data-ep-note]', host).textContent = action === 'verify' ? 'Checking Plex…' : 'Submitting…';
      const r = await MQ.send('POST', route(id) + '/' + action, body, AbortSignal.timeout(45000), { redirect: 'error', mode: 'same-origin' });
      busy = sending = false;
      if (!live()) return;
      for (const close of drawer.el.querySelectorAll('[data-close]')) close.disabled = false;
      const failedImport = action === 'import' && r.data?.state === 'approved' && positive(r.data?.actId)
        && ['failed', 'cancelled'].includes(r.data?.actStatus);
      const confirmsAction = failedImport || (action === 'approve' ? r.data?.state !== 'requested' : action === 'import'
        ? ['importing', 'awaitingPlex', 'available'].includes(r.data?.state) && positive(r.data?.actId) : true);
      if (!r.ok || !valid(r.data, id, detail) || !confirmsAction) {
        failure(r.status === 403 ? 'Permission to act on this request is unavailable.' : r.status === 409 ? 'The request or matching download changed. Reload before continuing.'
          : 'The server did not confirm the outcome. Reload the request before trying again.'); return;
      }
      detail = r.data; changed(detail);
      if (failedImport) {
        render(detail.actStatus === 'failed' ? 'The recorded import failed.' : 'The recorded import was cancelled.', true);
        return;
      }
      render(action === 'verify' && detail.state !== 'available' ? 'Plex availability has not been confirmed.' : 'Request updated. ' + label(detail.state) + '.', true);
    }
    host.addEventListener('click', e => {
      if (e.target.closest('[data-read]')) read(true);
      const b = e.target.closest('[data-action]'); if (b && !b.disabled) act(b.dataset.action);
    });
    read();
  }
  MQ.episodes = { enabled, list, mapped, label, badge, open };
})();
