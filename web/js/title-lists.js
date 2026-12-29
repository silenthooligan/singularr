/* Import lists: where titles a library adds by itself come from. Off, a trial that only shows what would be added, or on;
   the lists with a least rating and votes; the titles per day. Then what waits, what was added and from which list, and
   the titles no list adds. The owner's alone. Nothing is saved before Save. */
(() => {
  'use strict';
  const { $, $$, html, raw, fmt } = MQ;
  const MODES = [['off', 'Off', 'Nothing is added'], ['trial', 'Trial', 'Shows titles, adds nothing'],
    ['on', 'On', 'Adds titles by itself']];
  const SHOW = [['waiting', 'Waiting'], ['added', 'Added'], ['excluded', 'Excluded']];
  const LIMITS = { leastRating: [1, 9], leastVotes: [1, 1000000] };
  const said = (r, fallback) => r.data?.detail || r.data?.title || fallback;
  const many = (n, l) => MQ.plural(n, l.kind === 'show' ? 'show' : 'movie');

  MQ.titleListsWorkspace = async root => {
    let data = null, library = MQ.param('library'), reads = 0, timer = 0, lists = [];
    const open = { show: 'waiting', q: '', page: 1 };
    const row = () => data.libraries.find(l => l.library === library);
    const at = (more = '') => `/acquire/title-lists/${encodeURIComponent(library)}${more}`;
    const page = body => { root.innerHTML = String(html`<div class="mq-wrap rt-work il-work">${MQ.head({ title: 'Import lists' })}${body}</div>`); };
    const form = () => $('.il-form', root);
    const asked = l => ({ source: l.source, leastRating: l.leastRating ?? null, leastVotes: l.leastVotes ?? null });

    const counts = l => [l.revision && l.mode !== 'off' ? (l.waiting ? `${many(l.waiting, l)} waiting` : 'Nothing waiting') : '',
      l.mode === 'on' ? `${fmt.num(l.today)} of ${fmt.num(l.dailyLimit)} in 24 h` : '',
      l.passedAt ? `Last run ${fmt.rel(l.passedAt)}` : ''].filter(Boolean).join(' · ');
    function problems(l) {
      const search = html`<a class="mq-link" href="${MQ.to('activity', null, { tab: 'wanted' })}">Open Wanted</a>`;
      return html`${l.problem && l.mode !== 'off' ? html`<p class="ss-problem" role="status">${MQ.stateDot('failed', 'Not adding')} ${l.problem}</p>` : ''}
        ${l.mode === 'on' && l.search !== 'on' ? html`<p class="ss-problem" role="status">${MQ.stateDot('requested', 'Not downloading')} ${l.search === 'trial' ? 'Automatic search is on trial' : 'Automatic search is off'} ${search}</p>` : ''}`;
    }
    /* What a list said last. One added here says nothing before it is saved. */
    const state = l => (l.problem ? html`${MQ.stateDot('failed', 'Not read')}<small>${l.problem}</small>`
      : l.readAt ? html`${MQ.plural(l.titles, 'title')}<small title="${fmt.datetime(l.readAt)}">Read ${fmt.rel(l.readAt)}</small>`
        : l.titles == null ? html`<small>Not saved</small>` : html`<small>Not read so far</small>`);
    const shownName = l => html`<strong>${l.name}</strong>${/^https:/.test(l.source) ? html`<small>${l.source.replace(/^https:\/\/|\/json$/g, '')}</small>` : ''}`;

    function editor() {
      const l = row(), rest = data.offered.filter(o => (o.kind === 'all' || o.kind === l.kind) && !lists.some(x => x.source === o.source));
      const number = (x, n, key, label) => html`<input class="mq-input" type="number" inputmode="numeric" data-il-number="${key}" data-n="${n}" min="${LIMITS[key][0]}" max="${LIMITS[key][1]}" value="${x[key] ?? ''}" placeholder="Any" aria-label="${label}, ${x.name}">`;
      $('[data-il-lists]', root).innerHTML = String(html`${lists.length ? html`<div class="ss-table il-lists"><table aria-label="Lists"><thead><tr><th>List</th><th>Least rating</th><th>Least votes</th><th>Titles</th><th></th></tr></thead>
          <tbody>${lists.map((x, n) => html`<tr><td>${shownName(x)}</td><td data-label="Least rating">${number(x, n, 'leastRating', 'Least rating')}</td>
            <td data-label="Least votes">${number(x, n, 'leastVotes', 'Least votes')}</td><td data-il-state="${x.source}">${state(x)}</td>
            <td class="rt-acts"><button type="button" class="mq-btn mq-btn--sm" data-il-drop="${n}" aria-label="Remove ${x.name}">Remove</button></td></tr>`)}</tbody></table></div>` : html`<p>No lists chosen</p>`}
        <div class="il-add">
          ${rest.length ? html`<label class="mq-field">List<select class="mq-select" data-il-offered>${rest.map(o => html`<option value="${o.source}">${o.name}</option>`)}</select></label>
            <button type="button" class="mq-btn" data-il-add="offered">Add</button>` : ''}
          <label class="mq-field il-address">Public list<input class="mq-input" data-il-address type="text" inputmode="url" autocomplete="off" spellcheck="false" placeholder="mdblist.com/lists/name/list"></label>
          <button type="button" class="mq-btn" data-il-add="address">Add address</button></div>`);
    }
    function draw() {
      const l = row();
      lists = l.lists.map(x => ({ ...x }));
      page(html`<div class="sub-bar"><label>Library <select class="mq-select" data-il-library>${data.libraries.map(x =>
          html`<option value="${x.library}"${raw(x.library === library ? ' selected' : '')}>${x.name}</option>`)}</select></label></div>
        <form class="mq-panel ss-library sw-form il-form" aria-label="Titles from lists" novalidate>
          <div class="ss-head"><h2>Titles from lists</h2>
            <div class="mq-seg" role="group" aria-label="Titles from lists">${MODES.map(([v, label]) => html`<button type="button" data-il-mode="${v}" aria-pressed="${v === l.mode}">${label}</button>`)}</div>
            <small data-il-says>${MODES.find(m => m[0] === l.mode)[2]}</small></div>
          <div data-il-lists></div>
          <div class="mq-field il-limit"><label for="il-limit">Added per day</label><input class="mq-input" id="il-limit" name="dailyLimit" type="number" inputmode="numeric" min="1" max="100" required value="${l.dailyLimit}"></div>
          <p class="ss-counts">${counts(l)}</p>
          <div data-il-problems>${problems(l)}</div>
          <div class="ss-actions"><button type="submit" class="mq-btn mq-btn--primary" disabled>Save</button></div></form>
        <section class="mq-panel sw-list" data-il-list aria-label="Titles"></section>`);
      editor();
      frame();
      titles();
      soon();
    }
    const draft = () => ({ mode: $('[data-il-mode][aria-pressed="true"]', form()).dataset.ilMode,
      dailyLimit: Number(form().elements.dailyLimit.value), lists: lists.map(asked) });
    function changed() {
      const l = row(), to = draft();
      $('[type="submit"]', form()).disabled = to.mode === l.mode && to.dailyLimit === l.dailyLimit && JSON.stringify(to.lists) === JSON.stringify(l.lists.map(asked));
    }
    async function save() {
      const l = row(), to = draft(), f = form();
      for (const input of $$('[type="number"]', f)) if (!input.checkValidity()) { input.reportValidity(); input.focus(); return; }
      if (to.mode !== 'off' && !to.lists.length) {
        MQ.toast('Choose at least one list', 'bad');
        ($('[data-il-offered]', f) || $('[data-il-address]', f)).focus();
        return;
      }
      if (to.mode === 'on' && l.mode !== 'on'
        && !await MQ.ask(`Add titles to ${l.name}?`, `Up to ${many(to.dailyLimit, l)} a day are added${l.search === 'on' ? ' and searched for' : ''}.`, 'Save')) return;
      $('[type="submit"]', f).disabled = true;
      const r = await MQ.send('PUT', at(), { revision: l.revision, ...to });
      if (!f.isConnected) return;
      if (!r.ok) {
        const stale = r.status === 409 && r.data?.title === 'Settings changed';
        MQ.toast(stale ? 'Changed elsewhere. Current settings loaded' : said(r, "Couldn't save the lists"), 'bad');
        if (stale) load(); else changed();
        return;
      }
      data.libraries[data.libraries.indexOf(l)] = r.data;
      draw();
      $('[data-il-mode][aria-pressed="true"]', root).focus();
      MQ.toast(to.mode === l.mode ? 'Lists saved' : `Titles from lists: ${MODES.find(m => m[0] === r.data.mode)[1]}`, 'ok');
    }
    function add(what) {
      const field = $(what === 'offered' ? '[data-il-offered]' : '[data-il-address]', root), source = field.value.trim();
      if (!source) { field.focus(); return; }
      if (lists.length >= 20) { MQ.toast('At most 20 lists', 'bad'); return; }
      if (lists.some(x => x.source === source)) { MQ.toast('Already chosen', 'bad'); return; }
      lists.push({ source, name: what === 'offered' ? field.selectedOptions[0].textContent : source.replace(/^https?:\/\//, '') });
      editor();
      changed();
      $(`[data-n="${lists.length - 1}"]`, root).focus();
    }

    /* ------------------------------------------------------------------------------------- the titles */
    function frame() {
      const from = data.managers.filter(m => m.kind === row().kind);
      $('[data-il-list]', root).innerHTML = String(html`<div class="sub-bar"><div class="mq-row ss-chips" role="group" aria-label="Show">${SHOW.map(([v, label]) =>
          html`<button type="button" class="mq-chip" data-il-show="${v}" aria-pressed="${v === open.show}">${label}</button>`)}</div>
        <form data-search class="mq-row"><input type="search" class="mq-input" aria-label="Title" placeholder="Find a title" value="${open.q}"><button class="mq-btn">Find</button></form></div>
        ${open.show === 'excluded' && from.length ? html`<div class="mq-row il-from">${from.map(m => html`<button type="button" class="mq-btn" data-il-from="${m.id}">Copy from ${m.name}</button>`)}</div>` : ''}
        <div data-il-rows></div>`);
    }
    const name = r => (r.year ? `${r.title} (${r.year})` : r.title);
    const link = r => html`<a class="mq-link" href="${MQ.to('title', { id: `${r.kind}-${r.tmdb}`, library })}">${r.title}</a><small>${r.year || ''}</small>`;
    const when = v => html`<span title="${fmt.datetime(v)}">${fmt.rel(v)}</span>`;
    const button = (act, label, r, n) => html`<button type="button" class="mq-btn mq-btn--sm" data-il-act="${act}" data-n="${n}" aria-label="${label} ${name(r)}">${label}</button>`;
    const LISTS = {
      waiting: { heads: ['List', 'Rating', ''], none: () => (row().mode === 'off' ? 'Lists are off' : row().lists.some(l => !l.readAt && !l.problem) ? 'Lists are being read' : 'No titles waiting'),
        cells: (r, n) => html`<td>${r.list}</td><td data-label="Rating">${r.rating ? html`${r.rating.toFixed(1)}<small>${MQ.plural(r.votes || 0, 'vote')}</small>` : html`<small>Not given</small>`}</td>
          <td class="rt-acts">${button('exclude', 'Exclude', r, n)}</td>` },
      added: { heads: ['List', 'State', ''], none: () => 'No titles added',
        cells: (r, n) => html`<td>${r.list}</td><td>${r.addedAt ? html`${MQ.stateDot('ok', 'Added')}<small>${when(r.addedAt)}</small>`
            : html`${MQ.stateDot('declined', 'Not added')}<small>${r.problem}</small><small>Tried ${when(r.triedAt)}</small>`}</td>
          <td class="rt-acts">${r.addedAt ? '' : button('exclude', 'Exclude', r, n)}</td>` },
      excluded: { heads: ['Excluded', ''], none: () => 'No titles excluded',
        cells: (r, n) => html`<td>${when(r.excludedAt)}<small>${data.managers.find(m => m.id === r.excludedBy) ? `From ${data.managers.find(m => m.id === r.excludedBy).name}` : ''}</small></td>
          <td class="rt-acts">${button('allow', 'Allow', r, n)}</td>` },
    };
    let rows = [];
    async function titles() {
      const seq = ++reads, host = $('[data-il-rows]', root), out = open.show === 'excluded';
      if (!host.childElementCount) host.innerHTML = String(html`<div class="mq-loading" role="status">Loading</div>`);
      const query = new URLSearchParams({ ...(out ? { kind: row().kind } : { show: open.show }), page: open.page });
      if (open.q) query.set('q', open.q);
      const r = await MQ.send('GET', out ? '/acquire/title-exclusions?' + query : at('/titles?' + query));
      if (seq !== reads || !host.isConnected) return;
      if (!r.ok || !Array.isArray(r.data?.rows)) {
        host.innerHTML = String(html`<p role="status">Couldn't load titles <button type="button" class="mq-link" data-il-again>Retry</button></p>`);
        return;
      }
      const list = LISTS[open.show];
      rows = r.data.rows;
      host.innerHTML = String(html`${rows.length ? html`<div class="ss-table rt-table il-table il-table--${open.show}"><table aria-label="Titles">
          <thead><tr>${[row().kind === 'show' ? 'Show' : 'Movie', ...list.heads].map(h => html`<th>${h}</th>`)}</tr></thead>
          <tbody>${rows.map((x, n) => html`<tr><td>${link(x)}</td>${list.cells(x, n)}</tr>`)}</tbody></table></div>` : html`<p>${open.q ? 'No matches' : list.none()}</p>`}
        ${r.data.page > 1 || r.data.more ? html`<div class="mq-toolbar">
          ${r.data.page > 1 ? html`<button type="button" class="mq-btn mq-btn--sm" data-il-page="${r.data.page - 1}">Previous</button>` : ''}
          <span role="status">Page ${r.data.page}</span>
          ${r.data.more ? html`<button type="button" class="mq-btn mq-btn--sm" data-il-page="${r.data.page + 1}">Next</button>` : ''}</div>` : ''}`);
    }
    /* A list just saved is read within a minute: ask again until it is. */
    function soon() {
      clearTimeout(timer);
      const l = row();
      if (l.mode !== 'off' && l.lists.some(x => !x.readAt && !x.problem)) timer = setTimeout(() => form() && refresh(), 5000);
    }
    /* The counts and the titles again. A form with changes that are not saved stays as it is. */
    async function refresh() {
      const r = await MQ.send('GET', '/acquire/title-lists');
      const now = r.ok && r.data?.libraries?.find(l => l.library === library);
      if (!root.isConnected || !form()) return;
      if (now && now.revision === row().revision) {
        data.libraries[data.libraries.indexOf(row())] = now;
        for (const x of now.lists) {
          const mine = lists.find(y => y.source === x.source), cell = $$('[data-il-state]', root).find(c => c.dataset.ilState === x.source);
          if (mine) Object.assign(mine, { name: x.name, titles: x.titles, readAt: x.readAt, problem: x.problem });
          if (cell) cell.innerHTML = String(state(x));
        }
        $('.ss-counts', form()).textContent = counts(now);
        $('[data-il-problems]', form()).innerHTML = String(problems(now));
      }
      titles();
      soon();
    }
    async function act(b) {
      const r = rows[Number(b.dataset.n)], out = b.dataset.ilAct === 'exclude';
      b.disabled = true;
      const answer = await MQ.send(out ? 'PUT' : 'DELETE', `/acquire/title-exclusions/${r.kind}-${r.tmdb}`);
      if (!b.isConnected) return;
      if (!answer.ok) { b.disabled = false; MQ.toast(said(answer, "Couldn't change this title"), 'bad'); return; }
      MQ.toast(out ? `${r.title} is excluded` : `Lists may add ${r.title} again`, 'ok');
      refresh();
    }
    async function copy(b) {
      b.disabled = true;
      const r = await MQ.send('POST', '/acquire/title-exclusions/import', { manager: b.dataset.ilFrom });
      if (!b.isConnected) return;
      b.disabled = false;
      if (!r.ok) { MQ.toast(said(r, "Couldn't read the exclusions"), 'bad'); return; }
      const left = r.data.unmatched.length;
      MQ.toast([r.data.added ? `${MQ.plural(r.data.added, 'title')} excluded` : 'Nothing new to exclude', left ? `${fmt.num(left)} without a match` : ''].filter(Boolean).join(', '), left && !r.data.added ? 'bad' : 'ok');
      refresh();
    }

    async function load() {
      const r = await MQ.send('GET', '/acquire/title-lists');
      if (!root.isConnected) return;
      if (!r.ok || !Array.isArray(r.data?.libraries)) {
        page(MQ.empty(r.status === 403 ? 'Only the owner can open Import lists' : "Couldn't load Import lists", '', 'layers', r.status === 403 ? '' : html`<button type="button" class="mq-btn" data-il-load>Retry</button>`));
        return;
      }
      data = r.data;
      if (!data.libraries.length) {
        page(MQ.empty('No libraries managed by Singularr', 'Lists add titles only to libraries it manages.', 'layers', html`<a class="mq-btn" href="${MQ.to('settings', null, { tab: 'libraries' })}">Library settings</a>`));
        return;
      }
      if (!row()) library = data.libraries[0].library;
      draw();
    }
    root.addEventListener('click', e => {
      const b = e.target.closest('button');
      if (!b) return;
      if (b.dataset.ilMode) {
        $$('[data-il-mode]', root).forEach(x => x.setAttribute('aria-pressed', String(x === b)));
        $('[data-il-says]', root).textContent = MODES.find(m => m[0] === b.dataset.ilMode)[2];
        changed();
      } else if (b.dataset.ilAdd) add(b.dataset.ilAdd);
      else if (b.dataset.ilDrop) { lists.splice(Number(b.dataset.ilDrop), 1); editor(); changed(); ($('[data-il-offered]', root) || $('[data-il-address]', root)).focus(); }
      else if (b.dataset.ilShow) { Object.assign(open, { show: b.dataset.ilShow, page: 1 }); frame(); $(`[data-il-show="${open.show}"]`, root).focus(); titles(); }
      else if (b.dataset.ilPage) { open.page = Number(b.dataset.ilPage); titles(); }
      else if (b.dataset.ilAct) act(b);
      else if (b.dataset.ilFrom) copy(b);
      else if ('ilAgain' in b.dataset) titles();
      else if ('ilLoad' in b.dataset) load();
    });
    root.addEventListener('input', e => {
      const key = e.target.dataset.ilNumber;
      if (key) lists[Number(e.target.dataset.n)][key] = e.target.value === '' ? null : Number(e.target.value);
      if (key || e.target.name) changed();
    });
    /* Enter in the address adds it. The form is saved by its button. */
    root.addEventListener('keydown', e => { if (e.key === 'Enter' && 'ilAddress' in e.target.dataset) { e.preventDefault(); add('address'); } });
    root.addEventListener('change', e => { if ('ilLibrary' in e.target.dataset) location.assign(MQ.to('library', { workspace: 'lists', library: e.target.value })); });
    root.addEventListener('submit', e => {
      e.preventDefault();
      if ('search' in e.target.dataset) { Object.assign(open, { q: $('input', e.target).value.trim(), page: 1 }); titles(); } else save();
    });
    page(html`<div class="mq-loading" role="status">Loading</div>`);
    await load();
  };
})();
