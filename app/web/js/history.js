/* What happened to the libraries, newest first: what Singularr did, what others did in the folders, and what the
   managers say of themselves. The server searches, filters and pages; the demo answers the same way from its sample. */
(() => {
  'use strict';
  const { $, html, raw, icon, fmt } = MQ;
  const PAGE = 200;
  const EVENT = {
    grabbed: ['Grabbed', 'info'], imported: ['Imported', 'ok'], upgraded: ['Upgraded', 'ok'], found: ['Found', 'info'],
    processed: ['Processed', 'proc'], changed: ['Changed', 'warn'], renamed: ['Renamed', 'mute'], moved: ['Moved', 'mute'],
    removed: ['Removed', 'mute'], restored: ['Restored', 'ok'], read: ['Folders read', 'mute'], taken: ['Taken over', 'info'],
    returned: ['Given back', 'info'], declined: ['Not imported', 'mute'], failed: ['Failed', 'bad'],
  };
  const WHAT = [
    ['all', 'All'], ['imported', 'Imported', ['imported', 'upgraded', 'found']], ['grabbed', 'Grabbed', ['grabbed']],
    ['changed', 'Changed', ['processed', 'changed', 'renamed', 'moved']], ['removed', 'Removed', ['removed']],
    ['restored', 'Restored', ['restored']], ['declined', 'Not imported', ['declined']], ['failed', 'Failed', ['failed']], ['libraries', 'Libraries', ['read', 'taken', 'returned']],
  ];
  const HOW = { download: 'Download', person: 'By hand', flow: 'Processing', cleanup: 'Cleanup', outside: 'Outside Singularr', manager: 'Manager' };
  const KINDS = [['all', 'All'], ['movie', 'Movies'], ['show', 'Shows']];

  const event = r => EVENT[r.event] || [r.event, 'mute'];
  const episode = r => (r.episode ? `${fmt.ep(r.episode.season, r.episode.number)} ${r.episode.title || ''}`.trim() : '');
  /* A first reading of the folders is about files that were there before. */
  const how = r => (r.event === 'read' ? '' : r.by === 'manager' ? r.via || HOW.manager : HOW[r.by] || r.by);
  const quality = r => (r.from ? html`<span class="mq-inline hi-from"><span class="muted">${fmt.quality(r.from)}</span>${icon('right', 'mq-icon--sm')}<b>${fmt.quality(r.quality)}</b></span>` : fmt.quality(r.quality));

  const COLUMNS = [
    { key: 'at', label: 'When', type: 'rel', always: true, sort: false, width: '104px', cls: 'c-dim', m: 'sub' },
    { key: 'title', label: 'Title', always: true, sort: false, m: 'main', width: '25%', value: r => r.title.title,
      render: r => MQ.titleCell(r.title, episode(r), r.title.id ? {} : { plain: true, href: false }) },
    { key: 'event', label: 'Event', always: true, sort: false, m: 'side', width: '132px', value: r => event(r)[0],
      render: r => html`<span class="mq-state" data-tone="${event(r)[1]}"><span class="mq-dot"></span>${event(r)[0]}</span>` },
    { key: 'by', label: 'How', sort: false, m: 'sub', width: '144px', value: how,
      render: r => (r.seeding ? html`<span class="mq-cell-two"><span>${how(r)}</span><small title="${`Still seeding in ${r.seeding}`}">Still seeding</small></span>` : how(r)) },
    { key: 'quality', label: 'Quality', sort: false, m: 'sub', width: '236px', value: r => fmt.quality(r.quality), render: quality },
    { key: 'detail', label: 'Detail', sort: false, cls: 'hide-md c-dim', m: 'hide', render: r => html`<span class="hi-line" title="${r.detail || ''}">${r.detail || ''}</span>` },
    { key: 'library', label: 'Library', sort: false, optional: true, cls: 'c-dim', m: 'hide', width: '120px' },
    { key: 'size', label: 'Size', type: 'size', sort: false, optional: true, m: 'hide', width: '92px' },
  ];

  /* The managers there are, and the libraries Singularr manages: a manager does not say which library a record is of. */
  const managers = () => (MQ.workspace?.integrations || []).filter(i => ['radarr', 'sonarr'].includes(i.type || i.id) && i.configured !== false);
  const libraries = () => (MQ.workspace?.libraries || []).filter(l => ['movie', 'show'].includes(l.kind) && (!MQ.live || l.management === 'native'));

  const asked = () => {
    const h = MQ.hash.all();
    const view = WHAT.find(w => w[0] === h.state) || WHAT[0];
    return { view: view[0], what: view[2]?.join(','), by: h.by, library: h.library, kind: ['movie', 'show'].includes(h.kind) ? h.kind : null, q: h.q?.trim() };
  };

  let sample = null;
  async function answer(query, signal) {
    if (MQ.live) {
      const data = await MQ.fetchJson('/activity/history?' + query, { tries: 1, signal });
      if (!Array.isArray(data?.history)) throw Object.assign(new Error('Incomplete answer'), { kind: 'parse', url: '/api/v1/activity/history' });
      return data;
    }
    sample ||= (await MQ.data('activity.json')).history;
    const get = k => query.get(k);
    const library = libraries().find(l => l.id === get('library'))?.name;
    const words = (get('q') || '').toLowerCase().split(/\s+/).filter(Boolean);
    const rows = sample.filter(r => (!get('what') || get('what').split(',').includes(r.event))
      && (!get('by') || r.by === get('by') || (r.by === 'manager' && r.via?.toLowerCase() === get('by')))
      && (!get('library') || r.library === library) && (!get('kind') || r.kind === get('kind'))
      && words.every(w => [r.title.title, episode(r), r.detail, r.group, r.indexer, r.quality, ...(r.files || []).flatMap(f => [f.name, f.to])].join(' ').toLowerCase().includes(w)));
    const from = Number(get('before') || 0), to = from + Number(get('limit'));
    return { history: rows.slice(from, to), next: rows.length > to ? String(to) : null };
  }

  function details(r) {
    if (r.act && MQ.delivery?.enabled()) { MQ.hash.set({ delivery: r.act }); return; }
    const [label, tone] = event(r);
    const files = r.files || [];
    const named = files.some(f => f.to);
    MQ.drawer({
      title: r.title.title, sub: MQ.join([episode(r) || r.title.year, fmt.datetime(r.at)], raw(' · ')), art: r.title.poster ? MQ.art(r.title.poster, 'w154', r.title.title) : '',
      wide: named,
      head: html`<div class="mq-row mt-2"><span class="mq-badge" data-tone="${tone}">${label}</span></div>`,
      body: html`<p class="hi-detail">${r.detail || ''}</p>
        ${MQ.kv([['How', r.by === 'manager' || !r.via ? how(r) : `${how(r)} · ${r.via}`], ['Library', r.library],
          ['Quality', r.from ? `${fmt.quality(r.from)} to ${fmt.quality(r.quality)}` : fmt.quality(r.quality)], ['Source', r.source],
          ['Release group', r.group], ['Indexer', r.indexer], ['Download', r.seeding ? `Still seeding in ${r.seeding}` : ''], ['Size', fmt.size(r.size)]])}
        ${files.length ? html`<h4>${files.length === 50 ? 'First 50 files' : MQ.plural(files.length, r.event === 'moved' ? 'folder' : 'file')}</h4>
          <ul class="hi-files">${files.map(f => html`<li>${named ? html`<span class="sr">From </span>` : ''}<code>${f.name}</code>${f.to ? html`<span class="hi-to">${icon('right', 'mq-icon--sm')}<span class="sr">to </span><code>${f.to}</code></span>` : ''}</li>`)}</ul>` : ''}`,
      foot: html`<a class="mq-btn mq-btn--ghost" href="${MQ.to('journal', null, { q: r.title.title })}">${icon('journal', 'mq-icon--sm')}Open in Journal</a><span class="mq-spacer"></span>
        ${r.title.id ? html`<a class="mq-btn" href="${MQ.to('title', { id: r.title.id }, { at: 'library' })}">${icon('folder', 'mq-icon--sm')}Files</a>` : ''}`,
      onClose: MQ.table.unmark,
    });
  }

  function mount(host) {
    const own = libraries();
    const pick = (key, label, any, list) => html`<label class="mq-inline"><span class="sr">${label}</span><select class="mq-select" data-pick="${key}" aria-label="${label}"><option value="">${any}</option>${list.map(([v, l]) => html`<option value="${v}">${l}</option>`)}</select></label>`;
    const panel = MQ.el(html`<section class="hi-panel" aria-label="History">
      <div class="mq-toolbar hi-bar"><span data-kinds></span>
        ${pick('by', 'How it came about', 'Any way', [...Object.entries(HOW).filter(([k]) => k !== 'manager'), ...managers().map(m => [m.id, m.name])])}
        ${own.length ? pick('library', 'Library', 'All libraries', own.map(l => [l.id, MQ.choiceName(l, own)])) : ''}
        <div class="mq-inputwrap">${icon('search')}<input class="mq-input" type="search" data-words placeholder="Title, release or file name" aria-label="Search the history"></div>
        ${MQ.folderImport?.available() ? html`<a class="mq-btn" href="${MQ.to('activity', null, { tab: 'import' })}">${icon('folder', 'mq-icon--sm')}Import files</a>` : ''}</div>
      <div class="mq-toolbar"><span class="mq-row hi-chips" data-chips role="group" aria-label="What happened"></span><button type="button" class="mq-btn mq-btn--ghost mq-btn--sm" data-clear-history hidden>${icon('x', 'mq-icon--sm')}Clear filters</button></div>
      <div data-rows></div><div class="mq-more" data-older hidden></div></section>`);
    host.replaceChildren(panel);
    const words = $('[data-words]', panel), list = $('[data-rows]', panel), older = $('[data-older]', panel);
    let rows = [], next = null, table = null, reading = null, shown = null, typed = 0;

    function controls(a) {
      $('[data-kinds]', panel).replaceChildren(MQ.seg(KINDS.map(([id, label]) => ({ id, label, icon: id === 'all' ? null : id })), a.kind || 'all', v => MQ.hash.set({ kind: v === 'all' ? null : v }), 'Type'));
      $('[data-chips]', panel).innerHTML = String(MQ.join(WHAT.map(([id, label]) => html`<button type="button" class="mq-chip" data-what="${id}" aria-pressed="${id === a.view}">${label}</button>`)));
      for (const s of panel.querySelectorAll('[data-pick]')) {
        const value = a[s.dataset.pick] || '';
        /* A manager or library that is gone can still be in an address: it stays chosen, by its id. */
        if (![...s.options].some(o => o.value === value)) s.append(new Option(value === 'manager' ? HOW.manager : value, value));
        s.value = value;
      }
      if (document.activeElement !== words) words.value = a.q || '';
      $('[data-clear-history]', panel).hidden = !(a.q || a.by || a.library || a.kind || a.view !== 'all');
    }
    function draw() {
      if (!table) {
        list.replaceChildren();
        table = MQ.table(list, {
          id: 'history', toolbar: 'mini', title: 'Newest first', rows: [], columns: COLUMNS, sort: null, pageSize: 0, virtual: true,
          onRow: details, api: () => 'GET /api/v1/activity/history?' + query(asked()), empty: { title: 'Nothing here', icon: 'clock' },
        });
      }
      table.update(rows);
      older.hidden = !next;
      older.innerHTML = String(html`<span role="status">${fmt.num(rows.length)} shown</span><button type="button" class="mq-btn mq-btn--sm" data-load>Load older</button>`);
    }
    function query(a, before) {
      const p = new URLSearchParams({ limit: PAGE });
      for (const k of ['what', 'by', 'library', 'kind', 'q']) if (a[k]) p.set(k, a[k]);
      if (before) p.set('before', before);
      return p;
    }
    /* One reading at a time: a new question ends the one before, whose answer would be of other filters. */
    async function read(more = false) {
      reading?.abort();
      const mine = reading = new AbortController();
      const a = asked();
      if (!more) panel.setAttribute('aria-busy', 'true');
      try {
        const data = await answer(query(a, more ? next : null), mine.signal);
        if (mine !== reading || !panel.isConnected) return;
        const have = new Set(more ? rows.map(r => r.id) : []);
        rows = [...(more ? rows : []), ...data.history.filter(r => !have.has(r.id))];
        next = data.next || null;
        draw();
      } catch (e) {
        if (mine !== reading || !panel.isConnected) return;
        if (more) older.innerHTML = String(html`<span role="status">Couldn't load older history</span><button type="button" class="mq-btn mq-btn--sm" data-load>Try again</button>`);
        else { table = null; rows = []; next = null; older.hidden = true; list.innerHTML = String(MQ.failed(e, 'history')); }
      } finally { if (mine === reading) panel.removeAttribute('aria-busy'); }
    }
    function follow() {
      if (!panel.isConnected) { removeEventListener('mq:hash', follow); reading?.abort(); return; }
      if (MQ.hash.get('tab') !== 'history') return;
      const a = asked(), now = JSON.stringify(a);
      if (now === shown) return;
      shown = now;
      controls(a);
      read();
    }
    panel.addEventListener('click', e => {
      const chip = e.target.closest('[data-what]');
      if (chip) { MQ.hash.set({ state: chip.dataset.what === 'all' ? null : chip.dataset.what }); $(`[data-what="${chip.dataset.what}"]`, panel)?.focus({ preventScroll: true }); return; }
      if (e.target.closest('[data-clear-history]')) { words.value = ''; MQ.hash.set({ q: null, state: null, kind: null, by: null, library: null }); words.focus(); return; }
      const load = e.target.closest('[data-load]');
      if (load) { load.disabled = true; load.textContent = 'Loading'; read(true); return; }
      if (e.target.closest('[data-retry]:not([data-signin])')) read();
    });
    panel.addEventListener('change', e => { const s = e.target.closest('[data-pick]'); if (s) MQ.hash.set({ [s.dataset.pick]: s.value || null }); });
    words.addEventListener('input', () => { clearTimeout(typed); typed = setTimeout(() => MQ.hash.set({ q: words.value.trim() || null }), 220); });
    addEventListener('mq:hash', follow);
    list.innerHTML = String(html`<div class="mq-loading" role="status">Loading</div>`);
    follow();
    return { reload: () => read() };
  }
  MQ.history = { mount };
})();
