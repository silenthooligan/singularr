/* What each library Singularr manages does by itself. Searches: off, a trial that sends nothing, or on; the live
   source it may ask and how often; for missing titles alone or upgrades too. Better files: asked or replaced, how
   many a day, and how long a replaced or deleted file is kept. Then what the last search of each title came to, and
   the files replaced and deleted, each with the way back. The owner's, on Wanted. Nothing is saved before Save. Requests and failed
   downloads use the live source in every mode. */
(() => {
  'use strict';
  const { $, $$, html, icon, fmt } = MQ;
  const MODES = [['off', 'Off', 'No automatic searches'], ['trial', 'Trial', 'Records its choices, sends nothing'],
    ['on', 'On', 'Sends its choices to the download client']];
  const MANAGERS = Object.entries(MQ.INDEXER_MANAGERS);
  const SOURCES = [['none', 'None'], ['direct', 'Direct indexers'], ...MANAGERS];
  const SOURCE = { collected: 'Collected releases', direct: 'Direct indexers', ...MQ.INDEXER_MANAGERS };
  /* What a library can choose: a manager nobody set up is named only while there is none. */
  const choices = (sources, now) => SOURCES.filter(([v]) => !MQ.INDEXER_MANAGERS[v] || v === now || sources.includes(v)
    || !MANAGERS.some(([type]) => sources.includes(type)));
  const OUTCOMES = [['taken', 'Sent', 'ok'], ['trial', 'Trial choice', 'info'], ['nothing', 'No match', 'mute'],
    ['held', 'Held', 'warn'], ['notSent', 'Not sent', 'warn'], ['error', 'Failed', 'bad'], ['unread', 'No data', 'warn']];
  const OUTCOME = Object.fromEntries(OUTCOMES.map(([id, label, tone]) => [id, { label, tone }]));
  const LIMITS = { dailyLimit: [1, 1000], repeatHours: [6, 2160], replaceLimit: [1, 200] };
  const KEEP = [0, 3, 7, 14, 30, 90];
  /* A replaced file: its state in words. */
  const KEPT = { kept: ['Original kept', 'info'], returning: ['Returning', 'warn'], returned: ['Original back', 'ok'], removed: ['Original removed', 'mute'], lost: ['Cannot be restored', 'bad'] };
  const days = n => (n ? MQ.plural(n, 'day') : 'No limit');

  MQ.searchSchedule = host => {
    let data = null, wanted = null, generation = 0, resultsRead = 0;
    /* The library whose list is open, which list ('results', 'replacements' or 'deleted'), the outcome picked and the page. */
    const open = { library: null, list: null, outcome: null, page: 1 };
    /* The libraries whose settings are open. They stay open over a save and a refresh. */
    const unfolded = new Set();
    const lists = { results: () => results(), replacements: () => replacements(), deleted: () => deleted() };
    const draftKey = { liveSource: String, dailyLimit: Number, repeatHours: Number, upgrades: v => v === 'true', replaceMode: String, replaceLimit: Number, keepDays: Number };
    const saved = (l, key) => (key === 'keepDays' ? l.keepDays || 0 : l[key]);
    /* A library without a monitored title has nothing to search for: it comes last. */
    const libraries = () => (data?.libraries || []).filter(l => !wanted || wanted === 'all' || l.kind === wanted)
      .sort((a, b) => !a.counts.monitored - !b.counts.monitored);
    const panel = id => $$('[data-ss-library]', host).find(el => el.dataset.ssLibrary === id);

    const idle = l => !l.counts.monitored && !l.counts.missing;
    const says = l => (idle(l) ? 'No monitored titles' : MODES.find(m => m[0] === l.mode)[2]);
    function counts(l) {
      const c = l.counts;
      if (idle(l)) return '';
      return [MQ.plural(c.missing, 'missing', 'missing'),
        l.liveSource !== 'none' && c.waiting ? `${fmt.num(c.waiting)} not searched live` : '',
        l.liveSource !== 'none' && l.mode !== 'off' ? `${fmt.num(c.live)} of ${fmt.num(l.dailyLimit)} live searches in 24 h` : '',
        l.upgrades ? `${fmt.num(c.upgrades)} can be upgraded` : '',
        c.trial ? MQ.plural(c.trial, 'trial choice') : '', c.taken ? `${fmt.num(c.taken)} sent in 7 d` : '',
        l.mode !== 'off' && c.read < c.monitored ? `${fmt.num(c.read)} of ${fmt.num(c.monitored)} titles read` : '',
        l.mode !== 'off' && c.unread ? `${MQ.plural(c.unread, 'title')} without data` : '',
        l.passedAt ? `Last run ${fmt.rel(l.passedAt)}` : ''].filter(Boolean).join(' · ');
    }
    function files(l) {
      const c = l.counts;
      return [c.held ? MQ.plural(c.held, 'better file waiting', 'better files waiting') : '',
        l.replaceMode === 'auto' ? `${fmt.num(c.replaced)} of ${fmt.num(l.replaceLimit)} replaced in 24 h` : '',
        c.kept ? `${MQ.plural(c.kept, 'replaced file')} kept, ${fmt.size(c.keptBytes)}` : '',
        c.deleted ? `${MQ.plural(c.deleted, 'deletion')} kept, ${fmt.size(c.deletedBytes)}` : ''].filter(Boolean).join(' · ');
    }
    function problems(l) {
      const blocked = !data.canReplace && (l.replaceMode === 'auto' || (l.keepDays && l.counts.kept));
      const stays = !data.canDelete && l.keepDays && l.counts.deleted;
      return html`${l.problem && l.mode !== 'off' ? html`<p class="ss-problem" role="status">${MQ.stateDot('failed', 'Not searching')} ${l.problem}</p>` : ''}
        ${blocked ? noAccess('Not replacing', 'replace') : ''}${stays ? noAccess('Not removing', 'delete') : ''}`;
    }
    const noAccess = (state, verb) => html`<p class="ss-problem" role="status">${MQ.stateDot('failed', state)} The placement worker may not ${verb} files.
      <a class="mq-link" href="${MQ.to('settings', null, { tab: 'integrations' })}">Open Integrations</a></p>`;
    function library(l) {
      const id = 'ss-' + l.library;
      const searched = l.revision > 0;
      const shown = list => open.library === l.library && open.list === list;
      const settings = unfolded.has(l.library);
      const kept = l.keepDays || 0;
      const keeps = KEEP.includes(kept) ? KEEP : [...KEEP, kept].sort((a, b) => a - b);
      const pick = (value, now, label) => html`<option value="${value}"${MQ.raw(String(value) === String(now) ? ' selected' : '')}>${label}</option>`;
      return html`<form class="ss-library" data-ss-library="${l.library}" aria-label="${l.name}">
        <div class="ss-head"><span class="mq-kind-icon">${icon(l.kind)}</span><h3>${l.name}</h3>
          <div class="mq-seg" role="group" aria-label="Automatic search">${MODES.map(([v, label]) =>
            html`<button type="button" data-ss-mode="${v}" aria-pressed="${v === l.mode}">${label}</button>`)}</div>
          <small data-ss-says>${says(l)}</small>
          <div class="ss-actions">
            <button type="button" class="mq-btn mq-btn--sm" data-ss-open="results" aria-expanded="${shown('results')}"${MQ.raw(searched ? '' : ' hidden')}>Results</button>
            <button type="button" class="mq-btn mq-btn--sm" data-ss-open="replacements" aria-expanded="${shown('replacements')}"${MQ.raw(l.counts.kept || l.counts.replaced || searched ? '' : ' hidden')}>Replaced files</button>
            <button type="button" class="mq-btn mq-btn--sm" data-ss-open="deleted" aria-expanded="${shown('deleted')}"${MQ.raw(l.counts.deleted ? '' : ' hidden')}>Deleted files</button>
            <button type="button" class="mq-btn mq-btn--sm" data-ss-settings aria-expanded="${settings}" aria-controls="${id}-settings">${icon('settings', 'mq-icon--sm')}Settings</button></div></div>
        <div class="ss-lines"><p class="ss-counts">${counts(l)}</p><p class="ss-counts" data-ss-files>${files(l)}</p></div>
        ${problems(l)}
        <div class="ss-settings" id="${id}-settings"${MQ.raw(settings ? '' : ' hidden')}>
        <div class="ss-fields">
          <div class="mq-field"><label for="${id}-source">Live source</label>
            <select class="mq-input" id="${id}-source" name="liveSource">${choices(data.sources, l.liveSource).map(([v, label]) =>
              html`<option value="${v}"${MQ.raw(v === l.liveSource ? ' selected' : '')}${MQ.raw(v === 'none' || v === l.liveSource || data.sources.includes(v) ? '' : ' disabled')}>${label}${v === 'none' || data.sources.includes(v) ? '' : ' · Not configured'}</option>`)}</select>
            <small>Also for requests and failed downloads</small></div>
          <div class="mq-field"><label for="${id}-limit">Live searches per day</label>
            <input class="mq-input" id="${id}-limit" name="dailyLimit" type="number" inputmode="numeric" min="1" max="1000" required value="${l.dailyLimit}">
            <small>Spread over 24 hours</small></div>
          <div class="mq-field"><label for="${id}-repeat">Hours between repeats</label>
            <input class="mq-input" id="${id}-repeat" name="repeatHours" type="number" inputmode="numeric" min="6" max="2160" required value="${l.repeatHours}">
            <small>New releases repeat sooner</small></div>
          <div class="mq-field"><label for="${id}-upgrades">Search for</label>
            <select class="mq-input" id="${id}-upgrades" name="upgrades">${pick(false, l.upgrades, 'Missing titles')}${pick(true, l.upgrades, 'Missing titles and upgrades')}</select>
            <small>Better scores come from new releases</small></div>
        </div>
        <div class="ss-fields" role="group" aria-label="Replacements">
          <div class="mq-field"><label for="${id}-replace">Better files</label>
            <select class="mq-input" id="${id}-replace" name="replaceMode">${pick('ask', l.replaceMode, 'Confirm each one')}${pick('auto', l.replaceMode, 'Replace automatically')}</select>
            <small>From searches and requests</small></div>
          <div class="mq-field"><label for="${id}-replaces">Replacements per day</label>
            <input class="mq-input" id="${id}-replaces" name="replaceLimit" type="number" inputmode="numeric" min="1" max="200" required value="${l.replaceLimit}"${MQ.raw(l.replaceMode === 'auto' ? '' : ' disabled')}>
            <small>Without asking</small></div>
          <div class="mq-field"><label for="${id}-keep">Keep replaced and deleted files</label>
            <select class="mq-input" id="${id}-keep" name="keepDays">${keeps.map(n => pick(n, kept, days(n)))}</select>
            <small data-ss-keep>${keepSays(kept)}</small></div>
        </div>
        <div><button type="submit" class="mq-btn mq-btn--primary" disabled>Save</button></div></div>
        <div data-ss-list${MQ.raw(open.library === l.library ? '' : ' hidden')}></div></form>`;
    }
    /* Save stands with the settings: a changed mode opens them. */
    function unfold(form, show) {
      if (show) unfolded.add(form.dataset.ssLibrary); else unfolded.delete(form.dataset.ssLibrary);
      $('.ss-settings', form).hidden = !show;
      $('[data-ss-settings]', form).setAttribute('aria-expanded', String(show));
    }
    const keepSays = n => (n ? 'Then removed for good' : 'Never removed');
    function draw() {
      const rows = libraries();
      host.hidden = !rows.length;
      if (!rows.length) { host.replaceChildren(); return; }
      host.innerHTML = String(html`<div class="mq-toolbar"><h2>Automatic search</h2>
        <button type="button" class="mq-btn mq-btn--sm" data-ss-refresh>Refresh</button></div>${rows.map(library)}`);
      if (rows.some(l => l.library === open.library)) lists[open.list]();
    }

    /* The form as it would be saved. */
    function draft(form) {
      return { mode: $('[data-ss-mode][aria-pressed="true"]', form).dataset.ssMode,
        ...Object.fromEntries(Object.entries(draftKey).map(([key, read]) => [key, read(form.elements[key].value)])) };
    }
    function changed(form) {
      const l = data.libraries.find(x => x.library === form.dataset.ssLibrary);
      const to = draft(form);
      form.elements.replaceLimit.disabled = to.replaceMode !== 'auto';
      $('[data-ss-keep]', form).textContent = keepSays(to.keepDays);
      $('[type="submit"]', form).disabled = !Object.keys(to).some(k => to[k] !== saved(l, k));
    }
    async function save(form) {
      const l = data.libraries.find(x => x.library === form.dataset.ssLibrary);
      const to = draft(form);
      for (const [key, [least, most]] of Object.entries(LIMITS)) {
        if (!Number.isInteger(to[key]) || to[key] < least || to[key] > most) { form.elements[key].reportValidity(); form.elements[key].focus(); return; }
      }
      /* What starts to happen to files, said before it does. */
      const says = [to.replaceMode === 'auto' && l.replaceMode !== 'auto' ? `Better files replace the ones in ${l.name}, up to ${to.replaceLimit} a day` : '',
        to.keepDays && to.keepDays !== saved(l, 'keepDays') ? `Replaced and deleted files are removed for good after ${days(to.keepDays)}` : ''].filter(Boolean);
      if (says.length && !await MQ.ask('Save these settings?', says.join('. '), 'Save', to.keepDays ? { danger: true } : {})) return;
      const button = $('[type="submit"]', form);
      button.disabled = true;
      const r = await MQ.send('PUT', '/acquire/schedules/' + encodeURIComponent(l.library), { revision: l.revision, ...to });
      if (!r.ok) {
        const stale = r.status === 409 && r.data?.title === 'Schedule changed';
        MQ.toast(stale ? 'Changed elsewhere. Current settings loaded' : r.data?.detail || r.data?.title || "Couldn't save automatic search", 'bad');
        if (stale) load(); else changed(form);
        return;
      }
      data.libraries[data.libraries.indexOf(l)] = r.data;
      const focused = form.contains(document.activeElement);
      const next = MQ.el(library(r.data));
      form.replaceWith(next);
      if (open.library === l.library) lists[open.list]();
      if (focused) $('[data-ss-mode][aria-pressed="true"]', next).focus();
      MQ.toast(to.mode === l.mode ? 'Settings saved' : `Automatic search: ${MODES.find(m => m[0] === r.data.mode)[1]}`, 'ok');
    }

    function result(r, l) {
      const known = OUTCOME[r.outcome] || { label: r.outcome, tone: 'mute' };
      const name = r.title || 'TMDB ' + r.tmdb;
      const at = MQ.to('title', { id: `${l.kind}-${r.tmdb}`, library: l.library }, { at: 'library', season: r.season == null ? null : String(r.season) });
      const state = html`<span class="mq-state" data-tone="${known.tone}"><span class="mq-dot"></span>${known.label}</span>`;
      return html`<tr><td><a class="mq-link" href="${at}">${name}</a><small>${r.season == null ? [r.year, r.edition].filter(Boolean).join(' · ') : fmt.ep(r.season, r.episode)}</small></td>
        <td>${r.act && MQ.delivery?.enabled() ? html`<a class="mq-link" href="${MQ.to('activity', null, { tab: 'history', delivery: r.act })}">${state}</a>` : state}
          ${r.wanted ? (r.upgrade ? html`<small>Upgrade</small>` : '') : html`<small>No longer wanted</small>`}</td>
        <td>${r.release || r.reason || ''}${r.release && r.reason && !['taken', 'trial'].includes(r.outcome) ? html`<small>${r.reason}</small>` : ''}${r.outcome === 'trial' && r.files?.length ? html`<small>In place of ${r.files.join(', ')}</small>` : ''}</td>
        <td>${SOURCE[r.source] || ''}<small title="${fmt.datetime(r.checkedAt)}">${fmt.rel(r.checkedAt)}</small>
          ${r.liveAgain ? html`<small>Live search from ${fmt.datetime(r.liveAgain)}</small>` : ''}</td></tr>`;
    }
    async function results() {
      const id = open.library, seq = ++resultsRead;
      const l = data.libraries.find(x => x.library === id);
      const list = panel(id) && $('[data-ss-list]', panel(id));
      if (!l || !list) return;
      begin(list);
      const query = new URLSearchParams({ page: open.page });
      if (open.outcome) query.set('outcome', open.outcome);
      const chips = html`<div class="mq-row ss-chips" role="group" aria-label="Result">${[[null, 'All'], ...OUTCOMES].map(([v, label]) =>
        html`<button type="button" class="mq-chip" data-ss-outcome="${v || ''}" aria-pressed="${(v || null) === open.outcome}">${label}</button>`)}</div>`;
      try {
        const page = await MQ.fetchJson(`/acquire/schedules/${encodeURIComponent(id)}/results?${query}`, { tries: 1 });
        if (seq !== resultsRead || open.library !== id || open.list !== 'results') return;
        list.innerHTML = String(html`${chips}${page.rows.length ? html`<div class="ss-table"><table aria-label="Search results">
          <thead><tr><th>${l.kind === 'show' ? 'Episode' : 'Movie'}</th><th>Result</th><th>Release</th><th>Source</th></tr></thead>
          <tbody>${page.rows.map(r => result(r, l))}</tbody></table></div>` : html`<p>No results</p>`}
          ${pages(page)}`);
      } catch {
        if (seq === resultsRead) list.innerHTML = String(html`${chips}<p role="status">Couldn't load results <button type="button" class="mq-link" data-ss-again>Retry</button></p>`);
      }
    }
    function begin(list) {
      list.hidden = false;
      if (!list.childElementCount) list.innerHTML = String(html`<div class="mq-loading" role="status">Loading</div>`);
    }
    const pages = page => (page.page > 1 || page.more ? html`<div class="mq-toolbar">
      ${page.page > 1 ? html`<button type="button" class="mq-btn mq-btn--sm" data-ss-page="${page.page - 1}">Previous</button>` : ''}
      <span role="status">Page ${page.page}</span>
      ${page.more ? html`<button type="button" class="mq-btn mq-btn--sm" data-ss-page="${page.page + 1}">Next</button>` : ''}</div>` : '');

    function replacement(r, l) {
      const at = MQ.to('title', { id: `${l.kind}-${r.tmdb}`, library: l.library }, { at: 'library', season: r.season == null ? null : String(r.season) });
      const [label, tone] = KEPT[r.state] || [r.state, 'mute'];
      const part = r.season == null ? r.edition || '' : r.episodes.map(e => fmt.ep(r.season, e)).join(', ');
      return html`<tr><td><a class="mq-link" href="${at}">${r.title}</a><small>${part}</small></td>
        <td data-label="Replacement">${r.installed}<small>${fmt.size(r.bytes)} · ${r.reason}</small></td>
        <td data-label="Replaced original">${r.original}<small>${fmt.size(r.originalBytes)}</small></td>
        <td><span class="mq-state" data-tone="${tone}"><span class="mq-dot"></span>${label}</span>
          <small title="${fmt.datetime(r.replacedAt)}">${r.import == null ? 'Replaced' : r.automatic ? 'Replaced automatically' : 'Replaced manually'} ${fmt.rel(r.replacedAt)}</small>
          ${r.goesAt ? html`<small>${r.state === 'returned' ? 'Replacement' : 'Original'} kept until ${fmt.datetime(r.goesAt)}</small>` : ''}
          ${r.checkedAt && r.state !== 'lost' ? html`<small title="${fmt.datetime(r.checkedAt)}">Kept file checked ${fmt.rel(r.checkedAt)}</small>` : ''}
          ${r.problem ? html`<small>${r.problem}</small>` : ''}
          ${r.state === 'kept' ? html`<button type="button" class="mq-btn mq-btn--sm" data-ss-back="${r.act}" data-name="${r.original}"${MQ.raw(r.import == null ? ' data-processed' : data.canReplace ? '' : ' disabled')} aria-label="Bring back ${r.original}">Bring back</button>` : ''}</td></tr>`;
    }
    async function replacements() {
      const id = open.library, seq = ++resultsRead;
      const l = data.libraries.find(x => x.library === id);
      const list = panel(id) && $('[data-ss-list]', panel(id));
      if (!l || !list) return;
      begin(list);
      try {
        const page = await MQ.fetchJson(`/acquire/schedules/${encodeURIComponent(id)}/replacements?page=${open.page}`, { tries: 1 });
        if (seq !== resultsRead || open.library !== id || open.list !== 'replacements') return;
        list.innerHTML = String(html`${page.rows.length ? html`<div class="ss-table ss-table--files"><table aria-label="Replaced files">
          <thead><tr><th>${l.kind === 'show' ? 'Episode' : 'Movie'}</th><th>Replacement</th><th>Replaced original</th><th>State</th></tr></thead>
          <tbody>${page.rows.map(r => replacement(r, l))}</tbody></table></div>` : html`<p>No replaced files</p>`}${pages(page)}`);
      } catch {
        if (seq === resultsRead) list.innerHTML = String(html`<p role="status">Couldn't load replaced files <button type="button" class="mq-link" data-ss-again>Retry</button></p>`);
      }
    }
    async function back(button) {
      if (!await MQ.ask('Bring this original back?', `“${button.dataset.name}” returns to the library. The file in its place is kept aside${'processed' in button.dataset ? '' : ', and this title is not replaced automatically again'}.`, 'Bring back')) return;
      button.disabled = true;
      const r = await MQ.send('POST', `/acquire/replacements/${button.dataset.ssBack}/undo`);
      MQ.toast(r.ok ? 'Bringing the original back' : r.data?.detail || r.data?.title || "Couldn't bring the original back", r.ok ? 'ok' : 'bad');
      if (open.list === 'replacements') replacements();
    }

    function deletion(c, l) {
      const row = MQ.fileChange(c);
      return html`<tr><td><a class="mq-link" href="${MQ.to('title', { id: `${l.kind}-${c.tmdb}`, library: l.library }, { at: 'library' })}">${c.title}</a></td>
        <td>${row.what}</td><td>${fmt.size(c.bytes)}</td>
        <td>${row.state}<small title="${fmt.datetime(c.doneAt)}">${fmt.rel(c.doneAt)}</small>${row.until ? html`<small>${row.until}</small>` : ''}${c.checkedAt && c.state === 'done' ? html`<small title="${fmt.datetime(c.checkedAt)}">Kept file checked ${fmt.rel(c.checkedAt)}</small>` : ''}${c.problem ? html`<small>${c.problem}</small>` : ''}
          ${row.back ? html`<button type="button" class="mq-btn mq-btn--sm" data-ss-restore="${c.id}"${MQ.raw(data.canDelete ? '' : ' disabled')} aria-label="Restore ${c.title}">Restore</button>` : ''}</td></tr>`;
    }
    async function deleted() {
      const id = open.library, seq = ++resultsRead;
      const l = data.libraries.find(x => x.library === id);
      const list = panel(id) && $('[data-ss-list]', panel(id));
      if (!l || !list) return;
      begin(list);
      try {
        const page = await MQ.fetchJson(`/acquire/libraries/${encodeURIComponent(id)}/files/changes?kept=true&page=${open.page}`, { tries: 1 });
        if (seq !== resultsRead || open.library !== id || open.list !== 'deleted') return;
        list.innerHTML = String(html`${page.rows.length ? html`<div class="ss-table ss-table--deleted"><table aria-label="Deleted files">
          <thead><tr><th>${l.kind === 'show' ? 'Show' : 'Movie'}</th><th>File</th><th>Size</th><th>State</th></tr></thead>
          <tbody>${page.rows.map(c => deletion(c, l))}</tbody></table></div>` : html`<p>No deleted files</p>`}${pages(page)}`);
      } catch {
        if (seq === resultsRead) list.innerHTML = String(html`<p role="status">Couldn't load deleted files <button type="button" class="mq-link" data-ss-again>Retry</button></p>`);
      }
    }
    async function restore(button) {
      button.disabled = true;
      const r = await MQ.send('POST', `/acquire/file-changes/${encodeURIComponent(button.dataset.ssRestore)}/undo`);
      MQ.toast(r.ok ? 'Restoring files' : r.data?.detail || r.data?.title || "Couldn't restore the files", r.ok ? 'ok' : 'bad');
      if (open.list === 'deleted') deleted();
    }

    async function load() {
      const seq = ++generation;
      host.setAttribute('aria-busy', 'true');
      try {
        const answer = await MQ.fetchJson('/acquire/schedules', { tries: 1 });
        if (seq !== generation) return;
        if (!Array.isArray(answer?.libraries) || !Array.isArray(answer.sources)) throw new Error('Incomplete answer');
        data = answer;
        draw();
      } catch {
        if (seq !== generation) return;
        data = null;
        host.hidden = false;
        host.innerHTML = String(html`<div class="mq-toolbar"><h2>Automatic search</h2></div>
          <p role="status">Couldn't load automatic search <button type="button" class="mq-link" data-ss-refresh>Retry</button></p>`);
      } finally {
        if (seq === generation) host.removeAttribute('aria-busy');
      }
    }

    host.addEventListener('click', e => {
      const b = e.target.closest('button');
      if (!b) return;
      const form = b.closest('[data-ss-library]');
      if ('ssRefresh' in b.dataset) load();
      else if (b.dataset.ssMode) {
        $$('[data-ss-mode]', form).forEach(x => x.setAttribute('aria-pressed', String(x === b)));
        $('[data-ss-says]', form).textContent = MODES.find(m => m[0] === b.dataset.ssMode)[2];
        changed(form);
        unfold(form, true);
      } else if ('ssSettings' in b.dataset) {
        unfold(form, b.getAttribute('aria-expanded') !== 'true');
      } else if (b.dataset.ssOpen) {
        const id = form.dataset.ssLibrary, was = open.library, same = was === id && open.list === b.dataset.ssOpen;
        if (was && panel(was)) {
          $('[data-ss-list]', panel(was)).hidden = true;
          $('[data-ss-list]', panel(was)).replaceChildren();
          $$('[data-ss-open]', panel(was)).forEach(x => x.setAttribute('aria-expanded', 'false'));
        }
        Object.assign(open, { library: same ? null : id, list: same ? null : b.dataset.ssOpen, outcome: null, page: 1 });
        if (open.library) { b.setAttribute('aria-expanded', 'true'); lists[open.list](); }
      } else if (b.dataset.ssBack) back(b);
      else if (b.dataset.ssRestore) restore(b);
      else if ('ssOutcome' in b.dataset) { Object.assign(open, { outcome: b.dataset.ssOutcome || null, page: 1 }); results(); }
      else if (b.dataset.ssPage) { open.page = Number(b.dataset.ssPage); lists[open.list](); }
      else if ('ssAgain' in b.dataset) lists[open.list]();
    });
    host.addEventListener('input', e => { const form = e.target.closest('[data-ss-library]'); if (form) changed(form); });
    host.addEventListener('submit', e => { e.preventDefault(); save(e.target); });

    /* Shown on Wanted for the kind picked: 'all', 'movie' or 'show'; null hides it. */
    return kind => {
      if (kind === wanted) return;
      const first = !wanted;
      wanted = kind;
      if (!kind) { generation++; host.hidden = true; return; }
      if (first || !data) load(); else draw();
    };
  };
})();
