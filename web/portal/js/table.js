// Copy of web/js/table.js. Edit the original and run web/tools/sync_portal.py.
/* Singularr web client, the one table. MQ.table(host, config) draws a toolbar (views, search, the Filter
   button and its panel, count, columns, density, the API request), the chosen filters, the table, paging and
   the bulk bar, and keeps its state in the address so a view can be linked.

   config:
     id         a short name; prefixes the address keys when a page holds several tables ('' for one)
     rows       array of objects
     columns    [{ key, label, type, value(row), render(row), sortValue(row), sort: false, align: 'end'|'center',
                   cls: 'hide-lg', width: '120px', optional: true (hidden until chosen), always: true (cannot hide), tip,
                   live: true (the cell is redrawn alone by patch(row), for values that change while the page is open),
                   m: 'main' | 'side' | 'sub' | 'hide' }]   on a phone a row is stacked: 'main' (the first column unless one says so) is the main line, 'side' sits at its
                   right, 'sub' goes on a line below, the rest is left out. Without m, a column keyed stage, state, status or
                   event is 'side' and a progress column is 'sub'
                type: text | num | size | date | rel | state | progress  (sets the default render and alignment)
     facets     [{ key, label, value(row) -> string | string[], labels: {value: label}, order: [values], sort: 'count' }]
                the Filter panel: a block per facet, each value with the count of rows it would leave; a row
                matches a facet when any of its values is chosen
     views      [{ id, label, filter(row), tone, sort: {key, dir} }]   saved views, shown as tabs with counts; the first is the
                default; a view's own sort applies until a column head is pressed
     search     row -> text to search (default: the text of the text columns); searchPlaceholder
     terms      a Set of words (lower case) a search finds at the start of a word only, where any other word is found
                anywhere: the names of codecs and their other words, so dv finds Dolby Vision and not adventure
     sort       { key, dir: 'asc' | 'desc' }  the default order
     pageSize   rows per page (default 50; 0 shows all and hides paging)
     selectable true to add checkboxes; bulk: [{ label, icon, tone, primary, onClick(rows), needs, kind, action }]
                actions for the selection (without onClick a bulk button cannot act: drawn by MQ.act with its needs,
                kind and action)
     rowHref    row -> address (a click on the row goes there)
     onRow      (row, tr) -> void (a click opens something; the row is marked open until MQ.table.unmark())
     rowId      row -> id (default row.id)
     rowAttrs   row -> extra attributes markup for the <tr>
     api        'GET /api/v1/...' or (state) -> string, shown by the API button
     empty      { title, text }
     extra      markup placed at the end of the toolbar (a view switch, say)
     toolbar    false hides the toolbar (small tables in panels); 'mini' shows a heading (title) with the count and
                only the columns, density and API buttons, for pages that filter several tables with one control row
                and pass the filtered rows through update(); heading: markup shown above
     grid       row -> card markup. Adds a posters and table switch: in posters mode the same filtered, sorted, paged rows
                are drawn as cards (a sort menu replaces the column heads). mode: 'grid' | 'table' is the first choice
     sticky     'tabs' when the page has sticky tabs above the table
     pageTotal  () -> filtered total for an externally sorted, already paged slice
     virtual    true: a long list (rows held in the page, not remote) is one list that draws only what is on screen and a
                margin around it, spacers standing for the rest (no paging); the keyboard and the drawer work on every row
     remote     { page(state, signal), ids(state, signal), loaded(result) } for server-side
                rows, totals, view and facet counts, available rating sources and selection by ID
     onSize     () -> page size changed, including while already on page one
     onShow     (rows) -> void, called after each draw with the rows now on screen (a page loads what only those rows need)
   returns { el, update(rows), patch(row), state, visible(), selected(), mode(), setMode(m) } */
(() => {
  'use strict';
  const { html, raw, esc, icon, fmt, $, $$ } = MQ;
  const titleCollator = new Intl.Collator('en', { numeric: true, sensitivity: 'base' });
  const cmp = (a, b) => (a == null || a === '' ? (b == null || b === '' ? 0 : 1) : b == null || b === '' ? -1 : typeof a === 'number' && typeof b === 'number' ? a - b : titleCollator.compare(String(a), String(b)));
  const RENDER = {
    text: v => v ?? '', num: v => fmt.num(v), size: v => fmt.size(v), date: v => fmt.date(v, true),
    rel: v => (v ? html`<span data-tip="${fmt.datetime(v)}">${fmt.rel(v)}</span>` : ''),
    state: v => (v ? MQ.stateDot(v) : ''), progress: v => (v == null ? '' : MQ.progress(v)),
  };
  let active = null; // the table the keyboard works on
  /* Virtual scrolling: lists longer than this draw a window; the margin drawn beyond the screen each way, in px; the
     columns whose change of value is a change of state (a patched row settles). */
  const VIRTUAL_MIN = 120; const MARGIN = 600; const STATEFUL = ['stage', 'state', 'status', 'event'];
  const clearBtn = html`<button type="button" class="mq-btn mq-btn--sm" data-clear>${icon('x', 'mq-icon--sm')}Clear filters</button>`;

  /* ---- facets, shared with the lists a page draws itself (the episodes of a show) */
  /* The chosen values of a facet are one address value, joined with |. A value may hold any character: its own |
     and % are written %7C and %25. A value's label is looked up among the facet's own labels alone. */
  const pack = list => list.map(v => String(v).replaceAll('%', '%25').replaceAll('|', '%7C')).join('|');
  const unpack = text => text.split('|').map(v => v.replaceAll('%7C', '|').replaceAll('%25', '%'));
  const labelOf = (fc, v) => (fc.labels && Object.hasOwn(fc.labels, v) ? fc.labels[v] : v);
  const facetVals = (fc, r) => { const v = fc.value ? fc.value(r) : r[fc.key]; return v == null || v === '' ? [] : Array.isArray(v) ? v : [String(v)]; };
  /* Whether a row passes every chosen facet but `skip`. */
  const boundValue = (values, edge) => values?.find(v => v.startsWith(edge + '='))?.split('=')[1] ?? '';
  const matchesFacet = (fc, chosen, row) => {
    if (!fc.range) return facetVals(fc, row).some(v => chosen.includes(v));
    const v = fc.value(row), min = boundValue(chosen, 'min'), max = boundValue(chosen, 'max');
    return v != null && (min === '' || v >= Number(min)) && (max === '' || v <= Number(max));
  };
  const passes = (facets, chosen, r, skip) => facets.every(fc => fc.key === skip || !chosen[fc.key] || matchesFacet(fc, chosen[fc.key], r));
  const SHOWN = 8;
  /* Whether a word is in a text at the start of a word of it. */
  const atStart = (t, w) => { for (let i = t.indexOf(w); i >= 0; i = t.indexOf(w, i + 1)) if (!i || !/[\p{L}\p{N}]/u.test(t[i - 1])) return true; return false; };
  /* The Filter panel: a block per facet with its values, each with the count of rows it would leave given the other
     facets' choices; the chosen values first among their facet's own order. A facet with more values shows the first
     eight and "N more". `rows` are the rows before the facets (after a view and the words); `more` the keys of the
     facets showing all of them. */
  function panelOf(facets, rows, chosen, more, facetCounts, pending = false) {
    const blocks = facets.map(fc => {
      if (fc.range) {
        return html`<fieldset class="mq-facet"><legend>${fc.label}</legend><div class="mq-rating-range">
          ${['min', 'max'].map(edge => html`<label>${edge === 'min' ? 'At least' : 'At most'}<input class="mq-input" type="number" inputmode="decimal" min="0" max="${fc.range}" step="0.1" placeholder="${edge === 'min' ? 0 : fc.range}" data-range="${fc.key}" data-edge="${edge}" value="${boundValue(chosen[fc.key], edge)}" aria-label="${fc.label} ${edge === 'min' ? 'minimum' : 'maximum'}"></label>`)}
          </div></fieldset>`;
      }
      const counts = new Map(Object.entries(facetCounts?.[fc.key] || {}));
      if (!facetCounts) for (const r of rows) if (passes(facets, chosen, r, fc.key)) for (const v of new Set(facetVals(fc, r))) counts.set(v, (counts.get(v) || 0) + 1);
      const picked = chosen[fc.key] || [];
      for (const v of picked) if (!counts.has(v)) counts.set(v, 0);
      if (!counts.size) return '';
      const order = fc.descending ? [...counts.keys()].sort((a, b) => cmp(b, a)) : fc.order ? [...counts.keys()].sort((a, b) => (fc.order.indexOf(a) + 1 || 999) - (fc.order.indexOf(b) + 1 || 999) || cmp(a, b))
        : [...counts.keys()].sort((a, b) => (fc.sort === 'count' ? counts.get(b) - counts.get(a) : 0) || cmp(labelOf(fc, a), labelOf(fc, b)));
      const all = more.has(fc.key);
      const shown = all ? order : order.filter((v, i) => i < SHOWN || picked.includes(v));
      const rest = order.length - shown.length;
      return html`<fieldset class="mq-fgroup" data-fgroup="${fc.key}"><legend>${fc.label}</legend>
        ${shown.map(v => html`<label class="mq-fopt"><input type="checkbox" class="mq-check" data-opt="${fc.key}" data-v="${v}"${raw(picked.includes(v) ? ' checked' : '')}><span>${labelOf(fc, v)}</span><small>${pending ? '' : fmt.num(counts.get(v))}</small></label>`)}
        ${rest > 0 ? html`<button type="button" class="mq-link mq-fmore" data-more="${fc.key}">${fmt.num(rest)} more</button>` : all && order.length > SHOWN ? html`<button type="button" class="mq-link mq-fmore" data-more="${fc.key}">Fewer</button>` : ''}</fieldset>`;
    }).filter(b => b !== '');
    return blocks.length ? html`<div class="mq-fpanel-grid">${blocks}</div>` : html`<div class="mq-search-empty">No values</div>`;
  }
  /* The chosen values, each a chip that drops it. */
  const chipsOf = (facets, chosen) => facets.flatMap(fc => (chosen[fc.key] || []).map(v => html`<button class="mq-chip" data-drop="${fc.key}" data-v="${v}" data-active="1">${fc.label}: <b>${fc.range ? (v.startsWith('min=') ? 'At least ' : 'At most ') + v.split('=')[1] : labelOf(fc, v)}</b>${icon('x')}</button>`));
  /* The Filter button: how many values are chosen, and whether the panel is open. */
  const filterBtn = (n, open, sm) => html`<button type="button" class="mq-btn${sm ? ' mq-btn--sm' : ''} mq-fbtn" data-filters aria-expanded="${open}" data-active="${n ? 1 : 0}">${icon('filter', 'mq-icon--sm')}Filter${n ? html`<b>${fmt.num(n)}</b>` : ''}</button>`;
  /* A checkbox of the panel that had the focus gets it back after the panel is drawn again. */
  const keepFocus = (box, draw) => {
    const a = document.activeElement;
    const was = a && box.contains(a) && a.matches('[data-opt], [data-more]') ? (a.dataset.opt ? `[data-opt="${CSS.escape(a.dataset.opt)}"][data-v="${CSS.escape(a.dataset.v)}"]` : `[data-more="${CSS.escape(a.dataset.more)}"]`) : null;
    const range = a && box.contains(a) && a.matches('[data-range]') ? `[data-range="${CSS.escape(a.dataset.range)}"][data-edge="${a.dataset.edge}"]` : null;
    draw();
    if (was || range) $(was || range, box)?.focus({ preventScroll: true });
  };

  MQ.table = (host, cfg) => {
    const id = cfg.id || '';
    const key = k => (id ? `${id}.${k}` : k);
    const cols = cfg.columns;
    const facets = cfg.facets || [];
    const views = cfg.views || [];
    const rowId = cfg.rowId || (r => r.id);
    const val = (c, r) => (c.value ? c.value(r) : r[c.key]);
    const mainKey = (cols.find(c => c.m === 'main') || cols[0]).key;
    const phone = c => (c.key === mainKey ? 'm-main' : c.m === 'hide' ? '' : c.m ? 'm-' + c.m : ['stage', 'state', 'status', 'event'].includes(c.key) ? 'm-side' : c.type === 'progress' ? 'm-sub' : '');
    const store = k => { try { return JSON.parse(localStorage.getItem(`mq:table:${cfg.id || location.pathname}:${k}`)); } catch { return null; } };
    const keep = (k, v) => { try { localStorage.setItem(`mq:table:${cfg.id || location.pathname}:${k}`, JSON.stringify(v)); } catch { /* private mode */ } };
    let rows = cfg.rows || [];
    let hidden = new Set(store('hidden') || cols.filter(c => c.optional).map(c => c.key));
    /* Row height: this table's own choice, else the person's preference (Settings, Appearance), else comfortable. */
    let density = store('density') || (document.documentElement.dataset.density === 'compact' ? 'compact' : 'comfortable');
    const modeIn = v => (v === 'grid' || v === 'table' ? v : null);
    let mode = cfg.grid ? modeIn(MQ.hash.get(key('mode'))) || modeIn(store('mode')) || cfg.mode || 'grid' : 'table';
    const selected = new Set();
    const remote = cfg.remote;
    const virtual = !!cfg.virtual && !remote && !cfg.pageTotal && !cfg.pinnedRow;
    let queryKey, criteriaKey, lastSearch, readTimer, pageRequest, selectionRequest;
    let result, metadata, readError, indexing = false;
    const available = field => !field.ratingSource || !remote || !metadata || metadata.sources.includes(field.ratingSource);
    let cursor = -1;
    let shown = [];
    /* Virtual scrolling's state: the window drawn ({grid, item, span, a, b}), the posters' measured lines, the items
       made by this draw (an item of an earlier draw is never kept), each row's measured height by its id (for one
       width and row height) and the rows' tops counted from them. */
    let win = null; let measured = null; let made = new WeakSet();
    const heights = new Map(); let heightsFor = ''; let offsets = null;
    /* The Filter panel: open or closed, and the facets showing all their values (this page's, not the address's). */
    let panelOpen = false;
    const more = new Set();

    const el = MQ.el(html`<div class="mq-tablebox" data-table="${id}">
      ${cfg.heading ? raw(String(cfg.heading)) : ''}
      ${views.length ? html`<nav class="mq-tabs" role="tablist" data-views></nav>` : ''}
      ${cfg.toolbar === false ? '' : cfg.toolbar === 'mini' ? html`<div class="mq-section-head"><h2>${cfg.title || ''}<span class="mq-count" data-count></span></h2><div class="mq-section-tools">${cfg.extra ? raw(String(cfg.extra)) : ''}
          <button class="mq-btn mq-btn--ghost mq-btn--icon mq-btn--sm" data-columns aria-label="Columns" data-tip="Columns">${icon('columns', 'mq-icon--sm')}</button>
          <button class="mq-btn mq-btn--ghost mq-btn--icon mq-btn--sm" data-density aria-label="Row height" data-tip="Row height">${icon('density', 'mq-icon--sm')}</button>
          ${cfg.api ? html`<button class="mq-btn mq-btn--ghost mq-btn--icon mq-btn--sm" data-api aria-label="API request" data-tip="API request">${icon('api', 'mq-icon--sm')}</button>` : ''}</div></div>` : html`<div class="mq-toolbar">
        <div class="mq-inputwrap">${icon('search')}<input class="mq-input" type="search" placeholder="${cfg.searchPlaceholder || 'Filter'}" aria-label="Search" data-q></div>
        <span data-facets class="mq-row" style="gap:6px"></span>
        <div class="mq-toolbar-end"><span class="mq-toolbar-count" data-count></span>${cfg.extra ? raw(String(cfg.extra)) : ''}
          ${cfg.grid || cfg.mobileSort ? html`<span class="mq-inline" data-sortbox><span class="sr">Sort by</span><select class="mq-select" data-sortsel aria-label="Sort by"></select><button class="mq-btn mq-btn--ghost mq-btn--icon" data-sortdir aria-label="Reverse order" data-tip="Reverse order">${icon('sort')}</button></span>` : ''}
          ${cfg.grid ? html`<span class="mq-seg" role="group" aria-label="View"><button type="button" data-mode="grid" aria-label="Posters" data-tip="Posters">${icon('grid')}</button><button type="button" data-mode="table" aria-label="Table" data-tip="Table">${icon('table')}</button></span>` : ''}
          <button class="mq-btn mq-btn--ghost mq-btn--icon" data-columns aria-label="Columns" data-tip="Columns">${icon('columns')}</button>
          <button class="mq-btn mq-btn--ghost mq-btn--icon" data-density aria-label="Row height" data-tip="Row height">${icon('density')}</button>
          ${cfg.api ? html`<button class="mq-btn mq-btn--ghost mq-btn--icon" data-api aria-label="API request" data-tip="API request">${icon('api')}</button>` : ''}
        </div></div><div class="mq-filterpanel" data-panel role="group" aria-label="Filters" hidden></div><div class="mq-active-filters" data-chosen hidden></div>`}
      <div class="mq-grid" data-grid hidden></div>
      <div class="mq-tablewrap"><table class="mq-table${cfg.sticky === 'tabs' ? ' mq-table--sticky-tabs' : ''}${cfg.sticky === false ? ' mq-table--nosticky' : ''}"><thead></thead><tbody></tbody></table><div class="mq-tablefoot" data-foot hidden></div></div>
      <div class="mq-bulk" data-bulk hidden></div></div>`);
    host.append(el);
    const table = $('table', el);
    const q = $('[data-q]', el);

    /* ---- state, read from the address */
    const st = () => {
      const h = MQ.hash.all();
      const [sk, sd] = (h[key('sort')] || '').split(':');
      const f = {};
      for (const fc of facets) { const v = h[key('f.' + fc.key)]; if (v) f[fc.key] = unpack(v); }
      return {
        q: h[key('q')] || '', view: (views.find(v => v.id === h[key('view')]) || views[0] || {}).id || '',
        sort: cols.some(c => c.key === sk) ? { key: sk, dir: sd === 'desc' ? 'desc' : 'asc' } : (views.find(v => v.id === h[key('view')]) || views[0] || {}).sort || cfg.sort || null,
        f, page: Math.max(1, parseInt(h[key('page')] || '1', 10) || 1), size: virtual ? 0 : store('size') || cfg.pageSize || (cfg.pageSize === 0 ? 0 : 50),
      };
    };
    const set = patch => MQ.hash.set(Object.fromEntries(Object.entries(patch).map(([k, v]) => [key(k), v])));
    const textOf = cfg.search || (r => cols.filter(c => !c.type || c.type === 'text').map(c => { const v = val(c, r); return Array.isArray(v) ? v.join(' ') : v ?? ''; }).join(' '));

    /* The rows a view and the words leave, before the facets: the Filter panel counts over them. */
    function base(s, candidates = rows) {
      const words = s.q.toLowerCase().split(/\s+/).filter(Boolean);
      const view = views.find(v => v.id === s.view);
      return candidates.filter(r => {
        if (view?.filter && !view.filter(r)) return false;
        if (words.length) { const t = textOf(r).toLowerCase(); if (!words.every(w => (cfg.terms?.has(w) ? atStart(t, w) : t.includes(w)))) return false; }
        return true;
      });
    }
    const filtered = (s, candidates) => base(s, candidates).filter(r => passes(facets, s.f, r));

    function cancelSelectionRequest() {
      selectionRequest?.abort();
      selectionRequest = null;
    }

    function readPage(s) {
      const query = JSON.stringify(s);
      if (query === queryKey) return;
      const criteria = JSON.stringify([s.q, s.view, s.f]);
      if (criteria !== criteriaKey) { cancelSelectionRequest(); selected.clear(); }
      const debounce = lastSearch != null && s.q !== lastSearch;
      queryKey = query;
      criteriaKey = criteria;
      lastSearch = s.q;
      clearTimeout(readTimer);
      pageRequest?.abort();
      const request = pageRequest = new AbortController();
      result = null;
      readError = null;
      indexing = false;
      rows = [];
      cursor = -1;
      const load = async () => {
        if (request.signal.aborted || !el.isConnected) return;
        try {
          const next = await remote.page(s, request.signal);
          if (request.signal.aborted || !el.isConnected) return;
          if (next.ready === false) {
            indexing = true;
            readTimer = setTimeout(load, 2000);
          } else {
            indexing = false;
            metadata = next;
            const lastPage = Math.max(1, Math.ceil(next.total / s.size));
            if (s.page > lastPage) { set({ page: lastPage > 1 ? lastPage : null }); return; }
            result = next;
            rows = next.rows;
            remote.loaded?.(next);
          }
        } catch (error) {
          if (request.signal.aborted || !el.isConnected) return;
          readError = error;
        }
        draw();
      };
      if (debounce) readTimer = setTimeout(load, 180);
      else load();
    }

    async function selectMatches() {
      if (selectionRequest || !result) return;
      const request = selectionRequest = new AbortController();
      draw();
      try {
        const ids = await remote.ids(st(), request.signal);
        if (request.signal.aborted || !el.isConnected) return;
        selected.clear();
        ids.forEach(id => selected.add(id));
      } catch {
        if (!request.signal.aborted) MQ.toast("Couldn't select all matches. Try again.", 'bad');
      } finally {
        if (selectionRequest === request) { selectionRequest = null; if (el.isConnected) draw(); }
      }
    }

    function draw() {
      if (cfg.grid) mode = modeIn(MQ.hash.get(key('mode'))) || mode;
      const focus = document.activeElement;
      const focusAttr = remote && el.contains(focus) && ['data-view', 'data-sort', 'data-sel', 'data-card-select', 'data-all', 'data-filters', 'data-page'].find(attr => focus.hasAttribute(attr));
      const focusRow = focusAttr && focus.closest('[data-id]')?.dataset.id;
      const s = st();
      if (remote) readPage(s);
      const visible = cols.filter(c => available(c) && (c.always || !hidden.has(c.key)));
      let list = remote ? rows : filtered(s);
      if (!remote && !cfg.pageTotal && s.sort) { const c = cols.find(x => x.key === s.sort.key); if (c) { const sv = c.sortValue || (r => val(c, r)); const d = s.sort.dir === 'desc' ? -1 : 1; list = [...list].sort((a, b) => { const x = sv(a); const y = sv(b); const e = (x == null || x === '') - (y == null || y === ''); return e || d * cmp(x, y); }); } }
      const total = remote ? result?.total ?? 0 : cfg.pageTotal ? cfg.pageTotal() : list.length;
      const libraryTotal = remote ? metadata?.libraryTotal : rows.length;
      const pages = s.size ? Math.max(1, Math.ceil(total / s.size)) : 1;
      const page = Math.min(s.page, pages);
      shown = s.size && !cfg.pageTotal && !remote ? list.slice((page - 1) * s.size, page * s.size) : list;
      table.dataset.density = density;

      /* views */
      const vn = $('[data-views]', el);
      if (vn) vn.innerHTML = String(MQ.join(views.map(v => {
        const n = remote ? metadata?.views?.[v.id] : rows.filter(r => !v.filter || v.filter(r)).length;
        if (remote && metadata && !n && v !== views[0] && v.id !== s.view) return '';
        return html`<a class="mq-tab" role="tab" href="#" data-view="${v.id}" aria-selected="${v.id === s.view}">${v.label}<span class="mq-tab-count"${raw(v.tone && n ? ` data-tone="${v.tone}"` : '')}>${n == null ? '' : fmt.num(n)}</span></a>`;
      })));

      /* the Filter button, its panel and the chosen values */
      const fn = $('[data-facets]', el);
      /* Anything that narrows the list (words, a filter, a view other than the first) can be cleared in one press. */
      const narrowed = !!(s.q || Object.keys(s.f).length || (s.view && s.view !== (views[0] || {}).id));
      const empty = () => {
        if (remote && !result) {
          if (readError) return MQ.failed(readError, cfg.nouns || cfg.noun + 's');
          return html`<div role="status" class="mq-empty">${indexing ? 'Preparing the movie index…' : 'Loading movies…'}</div>`;
        }
        const filteredOut = remote ? narrowed : !!rows.length;
        return MQ.empty(filteredOut ? 'No results' : cfg.empty?.title || 'No items', filteredOut ? '' : cfg.empty?.text || '', filteredOut ? 'filter' : cfg.empty?.icon || 'check', filteredOut && narrowed ? clearBtn : '');
      };
      const picked = Object.values(s.f).reduce((n, l) => n + l.length, 0);
      if (fn) fn.innerHTML = String(html`${facets.length ? filterBtn(picked, panelOpen) : ''}${narrowed ? html`<button class="mq-btn mq-btn--ghost mq-btn--sm" data-clear>${icon('x', 'mq-icon--sm')}Clear filters</button>` : ''}`);
      const pn = $('[data-panel]', el);
      if (pn) {
        pn.hidden = !(panelOpen && facets.length);
        if (!pn.hidden) keepFocus(pn, () => { pn.innerHTML = String(panelOf(facets.filter(f => available(f) || s.f[f.key]), remote ? [] : base(s), s.f, more, remote ? metadata?.facets || {} : undefined, remote && !result)); });
        else pn.innerHTML = '';
      }
      const an = $('[data-chosen]', el);
      if (an) {
        const chips = chipsOf(facets, s.f);
        an.hidden = !chips.length;
        an.innerHTML = chips.length ? String(html`${chips}`) : '';
      }
      const cn = $('[data-count]', el);
      if (cn && cfg.toolbar === 'mini') cn.textContent = fmt.num(total);
      else if (cn) cn.textContent = remote && !result ? '' : total === libraryTotal ? `${fmt.num(total)} ${total === 1 ? cfg.noun || 'row' : cfg.nouns || (cfg.noun ? cfg.noun + 's' : 'rows')}` : `${fmt.num(total)} of ${fmt.num(libraryTotal)}`;
      if (q && document.activeElement !== q) q.value = s.q;

      /* head */
      const allSel = shown.length > 0 && shown.every(r => selected.has(rowId(r)));
      const gridMode = cfg.grid && mode === 'grid';
      $('thead', table).innerHTML = gridMode ? '' : String(html`<tr>${cfg.selectable ? html`<th class="c-check"><input type="checkbox" class="mq-check" data-all aria-label="Select all on this page"${raw(allSel ? ' checked' : '')}></th>` : ''}${visible.map(c => {
        const al = c.align || (['num', 'size'].includes(c.type) ? 'end' : '');
        const sorted = s.sort?.key === c.key ? (s.sort.dir === 'desc' ? 'descending' : 'ascending') : '';
        return html`<th class="${al === 'end' ? 'c-num' : al === 'center' ? 'c-center' : ''} ${c.cls || ''}"${raw(c.width ? ` style="inline-size:${c.width}"` : '')}${raw(sorted ? ` aria-sort="${sorted}"` : '')}${raw(c.tip ? ` data-tip="${esc(c.tip)}"` : '')}>${c.sort === false || !c.label ? c.label || '' : html`<button class="mq-th-sort" data-sort="${c.key}">${c.label}${icon('sort')}</button>`}</th>`;
      })}</tr>`);

      /* On a phone, show the selected publisher beside its title, or the visible critics score. */
      const scoreOrder = cols.find(c => c.key === s.sort?.key && c.ratingSource)
        || visible.find(c => c.ratingSource === 'rtCritics');
      const scoreShown = visible.includes(scoreOrder);
      const cells = r => visible.map((c, ci) => {
            const al = c.align || (['num', 'size'].includes(c.type) ? 'end' : '');
            const body = c.render ? c.render(r) : (RENDER[c.type] || RENDER.text)(val(c, r));
            const metric = c.key === mainKey && scoreOrder && scoreOrder.value(r) != null
              ? html`<span class="mq-row-rating${scoreShown ? ' mq-row-rating--in-column' : ''}">${scoreOrder.label} ${scoreOrder.render(r)}</span>` : '';
            return html`<td class="${al === 'end' ? 'c-num' : al === 'center' ? 'c-center' : ''} ${c.type === 'date' ? 'mq-time' : ''} ${c.cls || ''} ${c.td || ''} ${phone(c)}" data-k="${c.key}">${Array.isArray(body) ? body.join(', ') : body}${metric}</td>`;
          });
      const tb = $('tbody', table);
      const rowHtml = (r, i) => {
        const rid = rowId(r);
        const href = cfg.rowHref?.(r);
        return String(html`<tr data-i="${i}" data-id="${rid}"${raw(win && !win.grid ? ` aria-rowindex="${i + 2}"` : '')}${raw(remote ? ' tabindex="-1"' : '')}${raw(href ? ` data-href="${esc(href)}"` : cfg.onRow ? ' data-row="1"' : '')}${raw(selected.has(rid) ? ' aria-selected="true"' : '')}${raw(cfg.rowAttrs ? cfg.rowAttrs(r) : '')}>${cfg.selectable ? html`<td class="c-check"><input type="checkbox" class="mq-check" data-sel aria-label="Select this row"${raw(selected.has(rid) ? ' checked' : '')}></td>` : ''}${cells(r)}</tr>`);
      };
      win = null; made = new WeakSet(); offsets = null;
      if (gridMode) {
        tb.replaceChildren();
      } else if (!shown.length) {
        tb.innerHTML = String(html`<tr><td class="m-main m-wide" colspan="${visible.length + (cfg.selectable ? 1 : 0)}" style="white-space:normal">${empty()}</td></tr>`);
      } else if (virtual && shown.length > VIRTUAL_MIN) {
        win = { grid: false, item: rowHtml, span: visible.length + (cfg.selectable ? 1 : 0) };
      } else {
        tb.innerHTML = shown.map(rowHtml).join('');
      }

      /* A screen reader is told the whole list's rows (its head is the first), and each drawn row its place. */
      if (win) table.setAttribute('aria-rowcount', String(shown.length + 1)); else table.removeAttribute('aria-rowcount');
      table.toggleAttribute('data-virtual', !!win);

      if (cfg.pinnedRow && !gridMode) {
        const pinned = cfg.pinnedRow();
        if (pinned) tb.insertAdjacentHTML('afterbegin', String(html`<tr data-pinned>${cells(pinned)}</tr>`));
      }
      const pageCheck = $('[data-all]', table);
      if (remote && pageCheck) {
        pageCheck.disabled = !shown.length;
        pageCheck.indeterminate = !allSel && shown.some(r => selected.has(rowId(r)));
      }

      const box = $('[data-sortbox]', el);
      if (box) { box.classList.toggle('mq-sort-stacked', !!cfg.grid && mode !== 'grid'); $('[data-sortsel]', el).innerHTML = String(MQ.join(cols.filter(c => c.label && c.sort !== false && (available(c) || s.sort?.key === c.key)).map(c => html`<option value="${c.key}"${raw(s.sort?.key === c.key ? ' selected' : '')}>${c.label}</option>`))); $('[data-sortdir] svg', el).style.transform = s.sort?.dir === 'desc' ? 'rotate(180deg)' : ''; }

      /* posters instead of the table */
      if (cfg.grid) {
        const g = mode === 'grid'; const gridEl = $('[data-grid]', el);
        table.hidden = g; gridEl.hidden = !g; $('.mq-tablewrap', el).classList.toggle('mq-tablewrap--bare', g);
        const card = r => String(remote && cfg.selectable
          ? html`<div class="mq-pick-card" data-id="${rowId(r)}">${cfg.grid(r)}<input type="checkbox" class="mq-check" data-card-select aria-label="Select ${r.title}"${raw(selected.has(rowId(r)) ? ' checked' : '')}></div>`
          : cfg.grid(r));
        gridEl.style.paddingBlock = '';
        if (g && virtual && shown.length > VIRTUAL_MIN) win = { grid: true, item: card };
        else if (g && shown.length) { gridEl.innerHTML = shown.map(card).join(''); number(gridEl, 0); }
        else if (g) gridEl.innerHTML = String(html`<div style="grid-column:1/-1">${empty()}</div>`);
        else gridEl.replaceChildren();
        gridEl.toggleAttribute('data-virtual', !!win?.grid);
        $$('[data-mode]', el).forEach(b => b.setAttribute('aria-pressed', String(b.dataset.mode === mode)));
        $$('button[data-columns], button[data-density]', el).forEach(b => (b.hidden = g));
      }
      /* a table wider than its box scrolls sideways (and gives up its sticky head) */
      requestAnimationFrame(() => { const w = $('.mq-tablewrap', el); w.classList.toggle('mq-tablewrap--wide', table.scrollWidth > w.clientWidth + 1); });

      /* foot */
      const foot = $('[data-foot]', el);
      foot.hidden = !s.size || total <= Math.min(s.size, 25);
      if (!foot.hidden) foot.innerHTML = String(html`<span>${fmt.num((page - 1) * s.size + 1)} to ${fmt.num(Math.min(page * s.size, total))} of ${fmt.num(total)}</span>
        <label class="mq-inline">Rows <select class="mq-select" data-size style="block-size:28px">${[...new Set([cfg.pageSize, s.size, 25, 50, 100, 250].filter(Boolean))].sort((x, y) => x - y).map(n => html`<option${raw(n === s.size ? ' selected' : '')}>${n}</option>`)}</select></label>
        <span class="mq-pager"><button class="mq-btn mq-btn--sm mq-btn--icon" data-page="${page - 1}"${raw(page <= 1 ? ' disabled' : '')} aria-label="Previous page">${icon('left', 'mq-icon--sm')}</button><span>Page ${page} of ${fmt.num(pages)}</span><button class="mq-btn mq-btn--sm mq-btn--icon" data-page="${page + 1}"${raw(page >= pages ? ' disabled' : '')} aria-label="Next page">${icon('right', 'mq-icon--sm')}</button></span>`);

      /* bulk */
      const bulk = $('[data-bulk]', el);
      bulk.hidden = !selected.size;
      if (selected.size) bulk.innerHTML = String(html`<span><b>${fmt.num(selected.size)}</b> selected</span>
        ${remote && result && selected.size < total ? html`<button class="mq-btn mq-btn--sm" data-matches${raw(selectionRequest ? ' disabled' : '')}>${selectionRequest ? 'Selecting…' : 'Select all ' + fmt.num(total) + ' matches'}</button>` : ''}
        ${(cfg.bulk || []).map((b, i) => ((remote ? b.onIds : b.onClick)
        ? html`<button class="mq-btn mq-btn--sm${b.tone === 'bad' ? ' mq-btn--danger' : ''}${b.primary ? ' mq-btn--primary' : ''}" data-bulk="${i}">${b.icon ? icon(b.icon, 'mq-icon--sm') : ''}${b.label}</button>`
        : MQ.act(b.label, { sm: true, icon: b.icon, danger: b.tone === 'bad', needs: b.needs, kind: b.kind, action: b.action })))}<button class="mq-btn mq-btn--ghost mq-btn--sm" data-none>Clear</button>`);
      /* A list drawn whole measures nothing: the next long list measures its own lines. */
      if (win) paint(true); else measured = null;
      cursor = Math.min(cursor, shown.length - 1);
      if (focusAttr && !focus.isConnected) {
        const item = focusRow ? `[data-id="${CSS.escape(focusRow)}"] ` : '';
        $(`${item}[${focusAttr}="${CSS.escape(focus.getAttribute(focusAttr))}"]`, el)?.focus({ preventScroll: true });
      }
      cfg.onShow?.(shown);
    }

    /* ---- virtual scrolling. A long list draws what is on screen and a margin around it; a spacer above and below
       stands for the rest (the grid's own padding, or a row of the table), so the page is as tall as the whole list
       and its scroll bar true. An item that stays in the window is kept as it is (its focus, the keyboard's mark, a
       card's tone); only the items that come into it are made, and a card made again takes at once the tone its
       poster gave before. Posters come in lines of one height, measured from the lines drawn. Rows are measured as
       they are drawn and keep their own heights (a phone wraps a long summary), a row not drawn yet counting as the
       mean of those measured; when the heights above the screen change, the row on screen stays where it is. The
       window is drawn again only when the screen nears its edge. */
    function number(box, from) { let k = from; for (const c of box.children) c.dataset.vi = k++; }
    const markItem = item => { item.style.outline = '1px solid var(--accent)'; item.style.outlineOffset = '-1px'; };
    /** The items from..to as nodes not yet drawn, each marked as this draw's, cards with the tones already known. */
    function make(from, to) {
      const t = document.createElement('template');
      t.innerHTML = shown.slice(from, to).map((r, k) => (win.grid ? win.item(r) : win.item(r, from + k))).join('');
      let k = from;
      for (const c of t.content.children) { if (win.grid) c.dataset.vi = k; k += 1; made.add(c); }
      MQ.toneKnown?.(t.content);
      return t.content;
    }
    /** Draws the items from..to in box: those already there stay, the others go, the missing ones are made. */
    function fill(box, from, to) {
      let lo = -1; let hi = -1;
      for (const c of [...box.children]) {
        const i = made.has(c) ? Number(win.grid ? c.dataset.vi : c.dataset.i) : -1;
        if (i >= from && i < to) { if (lo < 0) lo = i; hi = i; } else c.remove();
      }
      if (lo < 0) box.replaceChildren(make(from, to));
      else { if (from < lo) box.prepend(make(from, lo)); if (hi + 1 < to) box.append(make(hi + 1, to)); }
      const at = cursor >= from && cursor < to ? itemAt(cursor) : null;
      if (at && !at.style.outline) markItem(at);
    }
    /** The space the items not drawn stand for, above and below. */
    function pads(box, above, below) {
      if (win.grid) { box.style.paddingBlockStart = above ? `${above}px` : ''; box.style.paddingBlockEnd = below ? `${below}px` : ''; return; }
      const pad = h => { const tr = document.createElement('tr'); tr.className = 'mq-vpad'; tr.setAttribute('aria-hidden', 'true'); tr.insertCell().colSpan = win.span; tr.style.blockSize = `${h}px`; return tr; };
      if (above) box.prepend(pad(above));
      if (below) box.append(pad(below));
    }
    /** The first drawn item whose lower edge is on screen, and where it is: [index, top]. */
    function seen(box) {
      for (const c of box.children) {
        const i = win.grid ? c.dataset.vi : c.dataset.i; if (i == null) continue;
        const r = c.getBoundingClientRect(); if (r.bottom > 0 && r.height) return [Number(i), r.top];
      }
      return null;
    }
    /** Keeps an item seen before a change where it was. */
    function hold(box, was) {
      if (!was) return;
      const c = [...box.children].find(x => (win.grid ? x.dataset.vi : x.dataset.i) === String(was[0]));
      const d = c ? c.getBoundingClientRect().top - was[1] : 0;
      if (Math.abs(d) >= 1) scrollBy(0, d);
    }
    function lineOf(box) {
      const kids = [...box.children].filter(c => c.dataset.vi != null);
      if (!kids.length) return null;
      const per = Math.max(1, getComputedStyle(box).gridTemplateColumns.split(' ').filter(Boolean).length);
      const lines = Math.ceil(kids.length / per);
      const first = kids[0].getBoundingClientRect(); const last = kids[(lines - 1) * per].getBoundingClientRect();
      const unit = lines > 1 ? (last.top - first.top) / (lines - 1) : first.height + (parseFloat(getComputedStyle(box).rowGap) || 0);
      return unit > 0 ? { per, unit, lines } : null;
    }
    function paintGrid(box, force, around) {
      const n = shown.length; const key = `${density}:${box.clientWidth}`;
      if (measured?.key !== key) {
        let m = lineOf(box);
        if (!m) { fill(box, 0, Math.min(n, 48)); m = lineOf(box); if (!m) return; }
        measured = { key, per: m.per, unit: m.unit };
      }
      const { per, unit } = measured;
      const lines = Math.ceil(n / per);
      const near = Math.ceil(MARGIN / unit);
      let a; let b;
      if (around != null) { const l = Math.floor(around / per); a = l - near * 2; b = l + near * 2; }
      else { const top = box.getBoundingClientRect().top; a = Math.floor(-top / unit) - near; b = Math.ceil((innerHeight - top) / unit) + near; }
      a = Math.max(0, Math.min(a, lines)); b = Math.max(a, Math.min(lines, b));
      if (!force && a >= win.a && b <= win.b) return;
      if (around == null) { a = Math.max(0, a - near); b = Math.min(lines, b + near); }
      fill(box, a * per, Math.min(n, b * per));
      pads(box, a * unit, (lines - b) * unit);
      win.a = a; win.b = b;
      /* A card's height can change after the first measure (a font that arrives): the lines drawn say the true one. */
      const now = lineOf(box);
      if (now && now.per === per && now.lines > 1 && Math.abs(now.unit - unit) > 0.25) {
        const was = seen(box);
        measured.unit = now.unit;
        pads(box, a * now.unit, (lines - b) * now.unit);
        hold(box, was);
      }
    }
    /** Each drawn row's height, kept by its id; whether any changed. */
    function measureRows(box) {
      let changed = false;
      for (const tr of box.rows) {
        if (tr.dataset.i == null) continue;
        const h = tr.getBoundingClientRect().height; const id = rowId(shown[tr.dataset.i]);
        if (h > 0 && Math.abs((heights.get(id) ?? -1) - h) > 0.5) { heights.set(id, h); changed = true; }
      }
      if (changed) offsets = null;
      return changed;
    }
    /** The top of each row in the list and, last, the list's height: measured heights, the mean for the rest. */
    function rowTops() {
      if (offsets?.length === shown.length + 1) return offsets;
      let sum = 0; for (const h of heights.values()) sum += h;
      const mean = heights.size ? sum / heights.size : 44;
      offsets = new Float64Array(shown.length + 1);
      for (let i = 0; i < shown.length; i++) offsets[i + 1] = offsets[i] + (heights.get(rowId(shown[i])) ?? mean);
      return offsets;
    }
    /** The first row whose lower edge is below y (in the list), or the number of rows. */
    const rowAt = (tops, y) => { let lo = 0; let hi = tops.length - 1; while (lo < hi) { const mid = (lo + hi) >> 1; if (tops[mid + 1] > y) hi = mid; else lo = mid + 1; } return lo; };
    function paintRows(box, force, around) {
      const n = shown.length; const key = `${density}:${table.clientWidth}`;
      if (heightsFor !== key) { heights.clear(); heightsFor = key; offsets = null; }
      if (!heights.size) { fill(box, 0, Math.min(n, 40)); measureRows(box); }
      const was = seen(box);
      /* Rows measured for the first time can leave the screen short of rows: then the window is counted again. */
      for (let pass = 0; pass < 4; pass += 1) {
        let tops = rowTops(); let a; let b;
        if (around != null) { a = around - 40; b = around + 40; }
        else { const top = box.getBoundingClientRect().top; a = rowAt(tops, -top - MARGIN); b = rowAt(tops, innerHeight - top + MARGIN) + 1; }
        a = Math.max(0, Math.min(a, n)); b = Math.max(a, Math.min(n, b));
        if (!force && a >= win.a && b <= win.b) return;
        if (around == null) { a = rowAt(tops, tops[a] - MARGIN); b = Math.min(n, rowAt(tops, tops[b] + MARGIN) + 1); }
        fill(box, a, b);
        const changed = measureRows(box);
        tops = rowTops();
        pads(box, tops[a], tops[n] - tops[b]);
        win.a = a; win.b = b;
        hold(box, was);
        if (!changed || around != null) return;
        force = false;
      }
    }
    /** Draws the window over the screen; force draws it again even when it still covers the screen; around (an index)
        draws the items around that one. */
    function paint(force, around) {
      if (!win || !el.isConnected) return;
      if (win.grid) paintGrid($('[data-grid]', el), force, around);
      else paintRows(table.tBodies[0], force, around);
    }
    if (virtual) {
      let queued = false;
      const onScroll = () => {
        if (!el.isConnected && onPage) { removeEventListener('scroll', onScroll); removeEventListener('resize', onScroll); return; }
        if (!win || queued) return;
        queued = true;
        requestAnimationFrame(() => { queued = false; paint(false); });
      };
      addEventListener('scroll', onScroll, { passive: true });
      addEventListener('resize', onScroll);
      /* The focus on an item near the window's edge (Tab, the keyboard) draws the items beyond it at once, before the
         next key can ask for one of them. */
      el.addEventListener('focusin', e => { if (!win) return; const i = indexOf(e.target.closest?.(win.grid ? '[data-grid] > [data-vi]' : 'tbody tr[data-i]')); if (i >= 0) paint(false, i); });
    }

    /* ---- events */
    el.addEventListener('click', e => {
      active = ctl;
      const t = e.target;
      const view = t.closest('[data-view]'); if (view) { e.preventDefault(); set({ view: view.dataset.view === views[0]?.id ? null : view.dataset.view, sort: null, page: null }); return; }
      const sort = t.closest('[data-sort]'); if (sort) { const s = st(); const k = sort.dataset.sort; const c = cols.find(x => x.key === k); const first = ['num', 'size', 'date', 'rel', 'progress'].includes(c?.type) ? 'desc' : 'asc'; const dir = s.sort?.key === k ? (s.sort.dir === 'asc' ? 'desc' : 'asc') : first; set({ sort: `${k}:${dir}`, page: null }); return; }
      if (t.closest('[data-filters]')) { panelOpen = !panelOpen; draw(); if (panelOpen) $('[data-panel] :is([data-range], [data-opt])', el)?.focus(); return; }
      const mo = t.closest('[data-more]'); if (mo) { more.has(mo.dataset.more) ? more.delete(mo.dataset.more) : more.add(mo.dataset.more); draw(); return; }
      if (t.closest('.mq-filterpanel')) return;
      const drop = t.closest('[data-drop]'); if (drop) { const s = st(); const left = (s.f[drop.dataset.drop] || []).filter(v => v !== drop.dataset.v); set({ ['f.' + drop.dataset.drop]: pack(left) || null, page: null }); return; }
      if (t.closest('[data-clear]')) { if (q) q.value = ''; set({ ...Object.fromEntries(facets.map(f => ['f.' + f.key, null])), q: null, view: null, page: null }); return; }
      const pg = t.closest('[data-page]'); if (pg && !pg.disabled) { set({ page: pg.dataset.page === '1' ? null : pg.dataset.page }); el.scrollIntoView({ block: 'start', behavior: 'smooth' }); return; }
      if (t.closest('button[data-columns]')) { columnMenu(t.closest('button[data-columns]')); return; }
      const md = t.closest('[data-mode]'); if (md) { mode = md.dataset.mode; keep('mode', mode); set({ mode }); return; }
      if (t.closest('[data-sortdir]')) { const s = st(); if (s.sort) set({ sort: `${s.sort.key}:${s.sort.dir === 'asc' ? 'desc' : 'asc'}`, page: null }); return; }
      if (t.closest('button[data-density]')) { density = density === 'compact' ? 'comfortable' : 'compact'; keep('density', density); draw(); return; }
      if (t.closest('button[data-api]')) { apiMenu(t.closest('button[data-api]')); return; }
      if (remote && t.closest('[data-retry]')) { queryKey = null; draw(); return; }
      if (t.closest('[data-matches]')) { selectMatches(); return; }
      if (t.closest('[data-none]')) { cancelSelectionRequest(); selected.clear(); draw(); return; }
      const bk = t.closest('button[data-bulk]'); if (bk) { const b = cfg.bulk[bk.dataset.bulk]; const picked = remote ? [...selected] : rows.filter(r => selected.has(rowId(r))); if (!b.keepSelection) selected.clear(); (remote ? b.onIds : b.onClick)(picked); draw(); return; }
      if (t.matches('[data-all]')) { cancelSelectionRequest(); shown.forEach(r => (t.checked ? selected.add(rowId(r)) : selected.delete(rowId(r)))); draw(); return; }
      if (t.matches('[data-sel], [data-card-select]')) {
        cancelSelectionRequest();
        const id = t.matches('[data-card-select]') ? t.closest('.mq-pick-card').dataset.id : rowId(shown[t.closest('tr').dataset.i]);
        t.checked ? selected.add(id) : selected.delete(id);
        draw(); return;
      }
      const tr = t.closest('tbody tr[data-i]');
      if (tr && !t.closest('a, button, input, select, label')) open(tr);
    });
    el.addEventListener('change', e => {
      const input = e.target.closest('[data-range]');
      if (input) {
        const facet = input.dataset.range, edge = input.dataset.edge;
        const bounds = (st().f[facet] || []).filter(v => !v.startsWith(edge + '='));
        const opposite = boundValue(bounds, edge === 'min' ? 'max' : 'min');
        const crossed = input.value !== '' && opposite !== '' && (edge === 'min' ? input.valueAsNumber > Number(opposite) : input.valueAsNumber < Number(opposite));
        input.setCustomValidity(crossed ? 'The minimum must be at or below the maximum.' : '');
        if (!input.reportValidity()) return;
        if (input.value !== '') bounds.push(edge + '=' + input.valueAsNumber);
        set({ ['f.' + facet]: pack(bounds) || null, page: null });
        return;
      }
      const opt = e.target.closest('[data-opt]');
      if (opt) { const k = opt.dataset.opt; const cur = new Set(st().f[k] || []); opt.checked ? cur.add(opt.dataset.v) : cur.delete(opt.dataset.v); set({ ['f.' + k]: pack([...cur]) || null, page: null }); return; }
      if (e.target.matches('[data-sortsel]')) { const c = cols.find(x => x.key === e.target.value); set({ sort: `${c.key}:${['num', 'size', 'date', 'rel', 'progress'].includes(c.type) ? 'desc' : 'asc'}`, page: null }); return; } if (e.target.matches('[data-size]')) { keep('size', Number(e.target.value)); set({ page: null }); draw(); cfg.onSize?.(); } });
    q?.addEventListener('input', () => set({ q: q.value.trim() || null, page: null }));
    el.addEventListener('pointerenter', () => { active = ctl; });
    el.addEventListener('focusin', () => { active = ctl; });
    /* Escape in the Filter panel closes it, and the Filter button has the focus again. */
    el.addEventListener('keydown', e => { if (e.key === 'Escape' && panelOpen && e.target.closest('.mq-filterpanel')) { e.stopPropagation(); panelOpen = false; draw(); $('[data-filters]', el)?.focus(); } });
    function open(tr) {
      const r = shown[tr.dataset.i]; if (!r) return;
      if (tr.dataset.href) { location.href = tr.dataset.href; return; }
      if (cfg.onRow) { $$('tr[data-open]', table).forEach(x => x.removeAttribute('data-open')); tr.dataset.open = '1'; cfg.onRow(r, tr); }
    }
    function columnMenu(btn, focusKey) {
      const selectable = cols.filter(c => c.label && !c.always && available(c));
      const menu = MQ.menu(btn, [{ heading: 'Columns' }, ...selectable.map(c => ({
        label: c.label, checked: !hidden.has(c.key), keepOpen: true,
        onClick() {
          hidden.has(c.key) ? hidden.delete(c.key) : hidden.add(c.key);
          keep('hidden', [...hidden]); draw(); menu.close();
          columnMenu($('button[data-columns]', el), c.key);
        },
      })), '-', { label: 'Reset', icon: 'refresh', onClick() {
        hidden = new Set(cols.filter(c => c.optional).map(c => c.key)); keep('hidden', [...hidden]); draw();
      } }], { align: 'end' });
      if (!menu) return;
      menu.el.setAttribute('aria-label', 'Columns');
      const entries = $$('.mq-menu-item', menu.el);
      entries.forEach((item, i) => {
        item.setAttribute('role', selectable[i] ? 'menuitemcheckbox' : 'menuitem');
        if (selectable[i]) item.setAttribute('aria-checked', String(!hidden.has(selectable[i].key)));
        item.tabIndex = -1;
      });
      entries[Math.max(0, selectable.findIndex(c => c.key === focusKey))]?.focus({ preventScroll: true });
      menu.el.addEventListener('keydown', event => {
        const at = entries.indexOf(document.activeElement);
        const index = { ArrowDown: (at + 1) % entries.length, ArrowUp: (at + entries.length - 1) % entries.length,
          Home: 0, End: entries.length - 1 }[event.key];
        if (index != null) { event.preventDefault(); entries[index].focus(); }
        if (event.key === 'Tab') menu.close();
      });
    }
    function apiMenu(btn) {
      const s = st();
      /* The request is the one the page really makes, so it can be run as it stands. A page whose route takes the
         view's words and filters gives a function ({req, note}); for a plain string the route sends the whole list
         and the view is narrowed here, in the browser, which the menu says. */
      const given = typeof cfg.api === 'function' ? cfg.api(s) : cfg.api;
      const req = typeof given === 'string' ? given : given.req;
      const narrowed = !!(s.q || Object.keys(s.f || {}).length || (s.view && s.view !== views[0]?.id));
      const note = typeof given === 'string' ? (narrowed ? 'Returns the full list. Search, filters and sort apply in the browser.' : '') : given.note || '';
      const curl = `curl -H "Authorization: Bearer $SINGULARR_KEY" "${location.origin}${req.replace(/^GET /, '')}"`;
      const m = MQ.menu(btn, html`<div class="mq-menu-label">API request</div><div style="padding:6px 8px 8px;display:grid;gap:8px"><code class="mq-code mq-code--wrap">${req}</code>${note ? html`<p class="mq-menu-note">${note}</p>` : ''}<div class="mq-row"><button class="mq-btn mq-btn--sm" data-copy>${icon('copy', 'mq-icon--sm')}Copy as curl</button><a class="mq-btn mq-btn--ghost mq-btn--sm" href="${MQ.to('settings', null, { tab: 'api' })}">API reference</a></div></div>`, { align: 'end', wide: true, keepOpen: true });
      m?.el.querySelector('[data-copy]')?.addEventListener('click', () => MQ.copy(curl, 'curl command'));
    }
    const inGrid = () => cfg.grid && mode === 'grid';
    const rowElements = () => inGrid() ? (remote && cfg.selectable ? $$('[data-grid] .mq-card', el) : Array.from($('[data-grid]', el).children)) : $$('tbody tr[data-i]', table);
    /* An item's place in the whole list: a row's data-i, a card's data-vi (on the grid's child). */
    const indexOf = item => { const at = item && el.contains(item) ? (inGrid() ? item.closest('[data-vi]')?.dataset.vi : item.dataset.i) : null; return at == null ? -1 : Number(at); };
    const itemAt = i => rowElements().find(x => indexOf(x) === i);
    const move = delta => {
      if (!shown.length) return;
      const focused = indexOf(document.activeElement?.closest(inGrid() ? '.mq-card' : 'tr[data-i]'));
      cursor = Math.max(0, Math.min(shown.length - 1, (focused >= 0 ? focused : cursor) + delta));
      if (win && !itemAt(cursor)) paint(true, cursor);
      rowElements().forEach(item => {
        const on = indexOf(item) === cursor;
        if (!on) { item.style.outline = ''; return; }
        markItem(item);
        if (inGrid() || remote) item.focus({preventScroll:true});
        item.scrollIntoView({block:'nearest'});
      });
    };
    const ctl = {
      el, state: st, visible: () => shown, selected: () => rows.filter(r => selected.has(rowId(r))), mode: () => mode, setMode(m) { if (cfg.grid && modeIn(m)) { mode = m; keep('mode', m); set({ mode: m }); } },
      /** Apply this table's search and facets to rows before a page's own switches narrow them. */
      matching(candidates) { return filtered(st(), candidates); },
      update(next) { rows = next; selected.clear(); draw(); },
      /** Redraws the live cells of one row in place; the rest of the table is not touched. */
      patch(r) {
        const tr = [...table.tBodies[0].rows].find(x => x.dataset.id === String(rowId(r))); if (!tr) return;
        let moved = false;
        for (const c of cols) {
          if (!c.live) continue; const td = [...tr.cells].find(x => x.dataset.k === c.key); if (!td) continue;
          const was = td.textContent;
          td.innerHTML = String(c.render ? c.render(r) : (RENDER[c.type] || RENDER.text)(val(c, r)));
          if (STATEFUL.includes(c.key) && td.textContent !== was) moved = true;
        }
        /* A row whose state changed settles: its ground lights and fades (none under reduced motion). */
        if (moved) { tr.dataset.settle = ''; tr.addEventListener('animationend', () => tr.removeAttribute('data-settle'), { once: true }); }
      },
      key(e) {
        if (e.key === 'j' || e.key === 'ArrowDown') { e.preventDefault(); move(1); }
        else if (e.key === 'k' || e.key === 'ArrowUp') { e.preventDefault(); move(-1); }
        else if (e.key === 'Enter' && cursor >= 0 && !e.target.closest('a, button')) {
          const item = itemAt(cursor);
          if (item) { e.preventDefault(); if (inGrid()) item.click(); else open(item); }
        }
        else if (e.key === 'x' && cfg.selectable) {
          const index = indexOf(document.activeElement?.closest(inGrid() ? '.mq-card' : 'tr[data-i]'));
          if (index >= 0) cursor = index;
          if (cursor < 0) return;
          cancelSelectionRequest();
          const r = shown[cursor]; selected.has(rowId(r)) ? selected.delete(rowId(r)) : selected.add(rowId(r)); draw(); move(0);
        }
      },
    };
    /* A table follows the address while it is on the page. core.js raises mq:hash for every change of the address
       (a hashchange too), so this is its one listener, and a table that has left the page stops listening: pages
       build new tables on every tab and kind, and the old ones must not keep drawing. */
    let onPage = el.isConnected;
    const follow = () => {
      if (el.isConnected) onPage = true;
      else if (onPage) { removeEventListener('mq:hash', follow); return; }
      draw();
    };
    addEventListener('mq:hash', follow);
    draw();
    return ctl;
  };
  MQ.table.unmark = () => $$('tr[data-open]').forEach(x => x.removeAttribute('data-open'));
  /** The Filter panel's parts for a list a page draws itself (the episodes of a show): the facets' address values
      (pack, unpack), whether a row passes the chosen facets (passes(facets, chosen, row)), the panel
      (panel(facets, rows, chosen, more)), the chips of the chosen values (chips(facets, chosen)), the Filter
      button (button(count, open, small)) and keepFocus(panelBox, draw). The page keeps the state and draws. */
  // Keep saved column keys for the original TMDB, IMDb and RT critics columns.
  MQ.table.ratings = (rows, sources) => {
    const display = MQ.ratingDisplay;
    const scales = new Map(sources ? sources.map(source => [source, display.sources[source].scale]) : rows.flatMap(r => display.scores(r).map(f => [f.source, f.scale])));
    const columns = [], facets = [];
    for (const [source, spec] of Object.entries(display.sources)) {
      const scale = scales.get(source);
      if (!scale) continue;
      const key = ({ tmdb: 'rating', rtCritics: 'rt' })[source] || source;
      const fact = r => display.scores(r).find(f => f.source === source);
      const value = r => { const f = fact(r); return f ? f.score * scale / f.scale : null; };
      columns.push({ key, label: spec.short || spec.label, type: 'num', optional: source !== 'tmdb' && source !== 'rtCritics', value, ratingSource: source,
        tip: spec.label, render: r => { const f = fact(r); return f ? display.value(f) : ''; } });
      facets.push({ key, label: `${spec.short || spec.label} (0 to ${scale})`, value, range: scale, ratingSource: source });
    }
    return { columns, facets };
  };
  MQ.table.filters = { pack, unpack, passes, panel: panelOf, chips: chipsOf, button: filterBtn, keepFocus };
  document.addEventListener('keydown', e => {
    if (!active || e.ctrlKey || e.metaKey || e.altKey) return;
    if (/^(INPUT|TEXTAREA|SELECT)$/.test(document.activeElement?.tagName) || document.querySelector('.mq-drawer, .mq-dialog, .mq-menu, .mq-palette-scrim')) return;
    if (!document.body.contains(active.el)) { active = null; return; }
    active.key(e);
  });
})();
