/* Cleanup: which titles leave a library by the owner's rules. Off, a trial that removes nothing, or on; what viewers
   requested or everything; how long after it was watched or without a play; the notice before a title leaves and the
   removals per day. Then what is on the list with its day, what was removed and can be restored, and what is kept.
   The owner's alone. Nothing is saved before Save. */
(() => {
  'use strict';
  const { $, $$, html, raw, fmt } = MQ;
  const MODES = [['off', 'Off', 'Nothing is removed'], ['trial', 'Trial', 'Lists titles, removes nothing'],
    ['on', 'On', 'Removes titles after their notice']];
  const SCOPES = [['requested', 'Requested by viewers'], ['everything', 'Everything']];
  const SHOW = [['leaving', 'Leaving'], ['removed', 'Removed'], ['kept', 'Kept']];
  /* Each number of the form: its least and most, and whether it may be left empty. */
  const NUMBERS = { watchedDays: [0, 365, true], unplayedDays: [30, 3650, true], noticeDays: [1, 90], dailyLimit: [1, 100] };
  const NOT_ALLOWED = 'The placement worker may not delete files';
  const said = (r, fallback) => r.data?.detail || r.data?.title || fallback;
  const days = n => MQ.plural(n, 'day');
  const settings = tab => html`<a class="mq-link" href="${MQ.to('settings', null, { tab })}">${tab === 'libraries' ? 'Library settings' : 'Open Integrations'}</a>`;

  MQ.retentionWorkspace = async root => {
    let data = null, library = MQ.param('library'), reads = 0, timer = 0;
    const open = { show: 'leaving', q: '', page: 1 };
    const row = () => data.libraries.find(l => l.library === library);
    const at = (more = '') => `/acquire/retention/${encodeURIComponent(library)}${more}`;
    const page = body => { root.innerHTML = String(html`<div class="mq-wrap rt-work">${MQ.head({ title: 'Cleanup' })}${body}</div>`); };

    function counts(l) {
      const c = l.counts;
      return [c.leaving ? `${MQ.plural(c.leaving, 'title')} leaving, ${fmt.size(c.leavingBytes)}` : l.revision && l.mode !== 'off' ? 'No titles leaving' : '',
        c.waiting ? `${fmt.num(c.waiting)} on hold` : '',
        c.removed ? `${fmt.num(c.removed)} removed, ${fmt.size(c.removedBytes)}` : '', c.kept ? `${fmt.num(c.kept)} kept` : '',
        l.mode === 'on' ? `${fmt.num(c.today)} of ${fmt.num(l.dailyLimit)} in 24 h` : '',
        l.passedAt ? `Last run ${fmt.rel(l.passedAt)}` : ''].filter(Boolean).join(' · ');
    }
    const recovery = l => (l.keepDays ? `Restorable for ${days(l.keepDays)}` : 'Restorable until cleared by hand');
    function problems(l) {
      const stop = (state, text, tab) => html`<p class="ss-problem" role="status">${MQ.stateDot('failed', state)} ${text} ${tab ? settings(tab) : ''}</p>`;
      return html`${!l.linked ? stop('Not running', 'No linked media server library', 'libraries') : ''}
        ${!data.canDelete ? stop('Not removing', NOT_ALLOWED, 'integrations') : ''}
        ${l.problem && l.mode !== 'off' && l.linked && (data.canDelete || l.problem !== NOT_ALLOWED) ? stop('Paused', l.problem) : ''}`;
    }
    function draw() {
      const l = row();
      const number = (key, label, small) => {
        const [least, most, empty] = NUMBERS[key];
        return html`<div class="mq-field"><label for="rt-${key}">${label}</label><input class="mq-input" id="rt-${key}" name="${key}" type="number" inputmode="numeric" min="${least}" max="${most}"${raw(empty ? '' : ' required')} value="${l[key] ?? ''}"><small>${small}</small></div>`;
      };
      page(html`<div class="sub-bar"><label>Library <select class="mq-select" data-rt-library>${data.libraries.map(x =>
          html`<option value="${x.library}"${raw(x.library === library ? ' selected' : '')}>${x.name}</option>`)}</select></label></div>
        <form class="mq-panel ss-library sw-form rt-form" aria-label="Automatic removal" novalidate>
          <div class="ss-head"><h2>Automatic removal</h2>
            <div class="mq-seg" role="group" aria-label="Automatic removal">${MODES.map(([v, label]) => html`<button type="button" data-rt-mode="${v}" aria-pressed="${v === l.mode}">${label}</button>`)}</div>
            <small data-rt-says>${MODES.find(m => m[0] === l.mode)[2]}</small></div>
          <div class="ss-fields">
            <div class="mq-field"><label for="rt-scope">Titles</label><select class="mq-input" id="rt-scope" name="scope">${SCOPES.map(([v, label]) =>
              html`<option value="${v}"${raw(v === l.scope ? ' selected' : '')}>${label}</option>`)}</select><small>Those the owner requested stay</small></div>
            ${number('watchedDays', 'Days after watched', 'Empty: not used')}
            ${number('unplayedDays', 'Days without a play', 'Empty: not used')}
            ${number('noticeDays', 'Days of notice', 'Listed here first')}
            ${number('dailyLimit', 'Removals per day', recovery(l))}
          </div>
          <p class="ss-counts">${counts(l)}</p>
          ${problems(l)}
          <div class="ss-actions"><button type="submit" class="mq-btn mq-btn--primary" disabled>Save</button></div></form>
        <section class="mq-panel sw-list" data-rt-list aria-label="Titles"${raw(l.revision ? '' : ' hidden')}></section>`);
      scopeNote();
      if (l.revision) { frame(); titles(); }
    }
    const form = () => $('.rt-form', root);
    const scopeNote = () => { const s = form().elements.scope; s.nextElementSibling.textContent = s.value === 'requested' ? 'Those the owner requested stay' : 'Requested or not'; };
    function draft() {
      const f = form(), to = { mode: $('[data-rt-mode][aria-pressed="true"]', f).dataset.rtMode, scope: f.elements.scope.value };
      for (const key of Object.keys(NUMBERS)) to[key] = f.elements[key].value === '' ? null : Number(f.elements[key].value);
      return to;
    }
    function changed() {
      const l = row(), to = draft(), bad = form().elements;
      $('[type="submit"]', form()).disabled = !Object.keys(to).some(k => to[k] !== l[k] || (NUMBERS[k] && bad[k].validity.badInput));
    }
    async function save() {
      const l = row(), to = draft(), f = form();
      for (const [key, [least, most, empty]] of Object.entries(NUMBERS)) {
        const input = f.elements[key], fine = !input.validity.badInput && (to[key] == null ? empty : Number.isInteger(to[key]) && to[key] >= least && to[key] <= most);
        if (!fine) { input.reportValidity(); input.focus(); return; }
      }
      if (to.mode !== 'off' && to.watchedDays == null && to.unplayedDays == null) {
        MQ.toast('Enter days after watched, or days without a play', 'bad');
        f.elements.watchedDays.focus();
        return;
      }
      const kept = l.keepDays ? `Their files can be restored for ${days(l.keepDays)}.` : 'Their files can be restored.';
      if (to.mode === 'on' && (l.mode !== 'on' || (to.scope === 'everything' && l.scope !== 'everything'))
        && !await MQ.ask(`Remove titles from ${l.name}?`, `Up to ${MQ.plural(to.dailyLimit, 'title')} a day leave after ${days(to.noticeDays)} of notice. ${kept}`, 'Save', { danger: true })) return;
      $('[type="submit"]', f).disabled = true;
      const r = await MQ.send('PUT', at(), { revision: l.revision, ...to });
      if (!f.isConnected) return;
      if (!r.ok) {
        const stale = r.status === 409 && r.data?.title === 'Settings changed';
        MQ.toast(stale ? 'Changed elsewhere. Current settings loaded' : said(r, "Couldn't save the settings"), 'bad');
        if (stale) load(); else changed();
        return;
      }
      data.libraries[data.libraries.indexOf(l)] = r.data;
      draw();
      $('[data-rt-mode][aria-pressed="true"]', root).focus();
      MQ.toast(to.mode === l.mode ? 'Settings saved' : `Automatic removal: ${MODES.find(m => m[0] === r.data.mode)[1]}`, 'ok');
    }

    /* ------------------------------------------------------------------------------------- the list */
    function frame() {
      $('[data-rt-list]', root).innerHTML = String(html`<div class="sub-bar"><div class="mq-row ss-chips" role="group" aria-label="Show">${SHOW.map(([v, label]) =>
          html`<button type="button" class="mq-chip" data-rt-show="${v}" aria-pressed="${v === open.show}">${label}</button>`)}</div>
        <form data-search class="mq-row"><input type="search" class="mq-input" aria-label="Title" placeholder="Find a title" value="${open.q}"><button class="mq-btn">Find</button></form></div>
        <div data-rt-rows></div>`);
    }
    const part = r => (r.season == null ? (r.kind === 'show' ? 'All seasons' : '') : r.season === 0 ? 'Specials' : `Season ${r.season}`);
    const name = r => [r.title, part(r)].filter(Boolean).join(', ');
    const link = r => html`<a class="mq-link" href="${MQ.to('title', { id: `${r.kind}-${r.tmdb}`, library }, { at: 'library', season: r.season == null ? null : String(r.season) })}">${r.title}</a><small>${part(r)}</small>`;
    const size = r => html`${fmt.size(r.bytes)}<small>${MQ.plural(r.files, 'file')}</small>`;
    const when = v => html`<span title="${fmt.datetime(v)}">${fmt.rel(v)}</span>`;
    const why = r => html`${r.reason === 'watched' ? 'Watched' : 'Not played'}
      <small>${r.playedAt ? html`Last played ${when(r.playedAt)}` : html`Never played, added ${when(r.addedAt)}`}</small>
      ${r.askedFor.length ? html`<small>Requested by ${r.askedFor.join(', ')}</small>` : ''}`;
    const button = (act, label, r, n) => html`<button type="button" class="mq-btn mq-btn--sm" data-rt-act="${act}" data-n="${n}" aria-label="${label} ${act === 'show' ? r.title : name(r)}">${label}</button>`;
    const LISTS = {
      leaving: { heads: ['Reason', 'Size', 'Leaves', ''], none: 'No titles leaving',
        cells: (r, n) => html`<td>${why(r)}</td><td data-label="Size">${size(r)}</td>
          <td>${r.problem ? html`${MQ.stateDot('requested', 'On hold')}<small>${r.problem}</small>`
            : row().mode === 'trial' ? html`${MQ.stateDot('declined', 'Trial')}<small>Would leave ${fmt.date(r.leavesAt, true)}</small>`
              : html`<span title="${fmt.datetime(r.leavesAt)}">${new Date(r.leavesAt) <= MQ.now ? 'Next' : fmt.date(r.leavesAt, true)}</span>`}</td>
          <td class="rt-acts">${r.kind === 'show' ? html`${button('keep', 'Keep season', r, n)} ${button('show', 'Keep show', r, n)}` : button('keep', 'Keep', r, n)}</td>` },
      removed: { heads: ['Reason', 'Size', 'State', ''], none: 'No titles removed',
        cells: (r, n) => html`<td>${why(r)}</td><td data-label="Size">${size(r)}</td>
          <td>${r.state === 'removing' ? MQ.stateDot('approved', 'Removing') : r.state === 'restored' ? MQ.stateDot('ok', 'Restored') : MQ.stateDot('declined', 'Removed')}
            ${r.removedAt ? html`<small>${when(r.removedAt)}</small>` : ''}${r.problem ? html`<small>${r.problem}</small>` : ''}</td>
          <td class="rt-acts">${r.restorable ? button('restore', 'Restore', r, n) : r.state === 'removed' ? html`<small>Files no longer kept</small>` : ''}</td>` },
      kept: { heads: ['Kept', ''], none: 'No titles kept',
        cells: (r, n) => html`<td>${when(r.keptAt)}<small>${r.keptBy === 'restored' ? 'After it was restored' : 'Chosen by the owner'}</small></td>
          <td class="rt-acts">${button('release', 'Stop keeping', r, n)}</td>` },
    };
    let rows = [];
    async function titles() {
      const seq = ++reads, host = $('[data-rt-rows]', root);
      clearTimeout(timer);
      if (!host.childElementCount) host.innerHTML = String(html`<div class="mq-loading" role="status">Loading</div>`);
      const query = new URLSearchParams({ show: open.show, page: open.page });
      if (open.q) query.set('q', open.q);
      const r = await MQ.send('GET', at('/titles?' + query));
      if (seq !== reads || !host.isConnected) return;
      if (!r.ok || !Array.isArray(r.data?.rows)) {
        host.innerHTML = String(html`<p role="status">Couldn't load titles <button type="button" class="mq-link" data-rt-again>Retry</button></p>`);
        return;
      }
      const list = LISTS[open.show];
      rows = r.data.rows;
      host.innerHTML = String(html`${rows.length ? html`<div class="ss-table rt-table rt-table--${open.show}"><table aria-label="Titles">
          <thead><tr>${[row().kind === 'show' ? 'Season' : 'Movie', ...list.heads].map(h => html`<th>${h}</th>`)}</tr></thead>
          <tbody>${rows.map((x, n) => html`<tr><td>${link(x)}</td>${list.cells(x, n)}</tr>`)}</tbody></table></div>` : html`<p>${open.q ? 'No matches' : list.none}</p>`}
        ${r.data.page > 1 || r.data.more ? html`<div class="mq-toolbar">
          ${r.data.page > 1 ? html`<button type="button" class="mq-btn mq-btn--sm" data-rt-page="${r.data.page - 1}">Previous</button>` : ''}
          <span role="status">Page ${r.data.page}</span>
          ${r.data.more ? html`<button type="button" class="mq-btn mq-btn--sm" data-rt-page="${r.data.page + 1}">Next</button>` : ''}</div>` : ''}`);
      if (rows.some(x => x.state === 'removing')) timer = setTimeout(() => host.isConnected && titles(), 5000);
    }
    /* The counts and the list again. A form with changes that are not saved stays as it is. */
    async function refresh() {
      const r = await MQ.send('GET', '/acquire/retention');
      const now = r.ok && r.data?.libraries?.find(l => l.library === library);
      if (!root.isConnected || !form()) return;
      if (now) { Object.assign(row(), { counts: now.counts, passedAt: now.passedAt }); $('.ss-counts', form()).textContent = counts(row()); }
      titles();
    }
    async function act(b) {
      const r = rows[Number(b.dataset.n)], what = b.dataset.rtAct;
      const of = { kind: r.kind, tmdb: r.tmdb, ...(r.season == null || what === 'show' ? {} : { season: r.season }) };
      b.disabled = true;
      let answer;
      if (what === 'restore') {
        for (const id of r.changes) { answer = await MQ.send('POST', `/acquire/file-changes/${encodeURIComponent(id)}/undo`); if (!answer.ok) break; }
      } else answer = await MQ.send('POST', at(what === 'release' ? '/release' : '/keep'), of);
      if (!b.isConnected) return;
      if (!answer?.ok) { b.disabled = false; MQ.toast(said(answer || {}, "Couldn't change this title"), 'bad'); return; }
      MQ.toast({ keep: `${name(r)} is kept`, show: `Every season of ${r.title} is kept`, release: `${name(r)} follows the rules again`, restore: `Restoring ${name(r)}` }[what], 'ok');
      refresh();
    }

    async function load() {
      const r = await MQ.send('GET', '/acquire/retention');
      if (!root.isConnected) return;
      if (!r.ok || !Array.isArray(r.data?.libraries)) {
        page(MQ.empty(r.status === 403 ? 'Only the owner can open Cleanup' : "Couldn't load Cleanup", '', 'trash', r.status === 403 ? '' : html`<button type="button" class="mq-btn" data-rt-load>Retry</button>`));
        return;
      }
      data = r.data;
      if (!data.libraries.length) {
        page(MQ.empty('No libraries managed by Singularr', 'Titles leave only libraries it manages.', 'trash', html`<a class="mq-btn" href="${MQ.to('settings', null, { tab: 'libraries' })}">Library settings</a>`));
        return;
      }
      if (!row()) library = data.libraries[0].library;
      draw();
    }
    root.addEventListener('click', e => {
      const b = e.target.closest('button');
      if (!b) return;
      if (b.dataset.rtMode) {
        $$('[data-rt-mode]', root).forEach(x => x.setAttribute('aria-pressed', String(x === b)));
        $('[data-rt-says]', root).textContent = MODES.find(m => m[0] === b.dataset.rtMode)[2];
        changed();
      } else if (b.dataset.rtShow) {
        Object.assign(open, { show: b.dataset.rtShow, page: 1 });
        $$('[data-rt-show]', root).forEach(x => x.setAttribute('aria-pressed', String(x === b)));
        titles();
      } else if (b.dataset.rtPage) { open.page = Number(b.dataset.rtPage); titles(); }
      else if (b.dataset.rtAct) act(b);
      else if ('rtAgain' in b.dataset) titles();
      else if ('rtLoad' in b.dataset) load();
    });
    root.addEventListener('input', e => { if (e.target.name) { if (e.target.name === 'scope') scopeNote(); changed(); } });
    root.addEventListener('change', e => { if ('rtLibrary' in e.target.dataset) location.assign(MQ.to('library', { workspace: 'cleanup', library: e.target.value })); });
    root.addEventListener('submit', e => {
      e.preventDefault();
      if ('search' in e.target.dataset) { Object.assign(open, { q: $('input', e.target).value.trim(), page: 1 }); titles(); } else save();
    });
    page(html`<div class="mq-loading" role="status">Loading</div>`);
    await load();
  };
})();
