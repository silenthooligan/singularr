/* Movies: the movie library as posters or as a table. Saved views (missing, can be upgraded,
   several editions, recently added), the Filter panel (what the files are among the rest: a movie
   matches when any of its files does), sort, columns, selection; a row or a card opens the title
   page. Genres, studios and collections in a row are links of their own.
   ?library=<id> keeps to one movie library when the server has several. */
(() => {
  'use strict';
  const { html, raw, icon, fmt, $ } = MQ;
  const DAY = 864e5;
  const dot = raw('<span class="faint">·</span>');
  const sortTitle = t => String(t || '').replace(/^[^\p{L}\p{N}]+/u, '').replace(/^(the|a|an)\s+/i, '').replace(/^[^\p{L}\p{N}]+/u, '').toLowerCase();
  const hasFile = r => r.files > 0;
  const resKey = r => (!r.resolution ? '' : r.resolution >= 2160 ? '4K' : r.resolution >= 1080 ? '1080p' : r.resolution >= 720 ? '720p' : 'SD');
  const decade = y => (y ? `${Math.floor(y / 10) * 10}s` : '');
  const none = (text = 'None') => html`<span class="faint">${text}</span>`;
  /* A link that sets a filter on this page without losing the rest of the address. */
  const filterLink = (key, value, label) => html`<a class="lib-filter" href="#f.${key}=${encodeURIComponent(value)}" data-f="${key}" data-v="${value}">${label ?? value}</a>`;
  const postersFirst = () => !location.hash && !MQ.param('library') && (() => {
    try { return JSON.parse(localStorage.getItem(`mq:table:${location.pathname}:mode`)) !== 'table'; }
    catch { return true; }
  })();
  const index = document.body.dataset.source !== 'sample' && postersFirst()
    ? MQ.fetchJson('/library/movies?posters=true&firstPage=true', { tries: 1 }).catch(() => null) : null;
  const collator = new Intl.Collator('en', { numeric: true, sensitivity: 'base' });
  function showIndex(root, data, failed = false) {
    if (!Array.isArray(data?.columns) || !Array.isArray(data?.rows)) return false;
    const rows = MQ.rows(data);
    const bounded = Number.isSafeInteger(data.total);
    if (!bounded) {
      for (const row of rows) row.sortKey = sortTitle(row.title);
      rows.sort((a, b) => Number(!a.sortKey) - Number(!b.sortKey) || collator.compare(a.sortKey, b.sortKey));
    }
    const status = failed ? html`File details and filters couldn’t load. <button type="button" class="mq-btn mq-btn--sm" data-retry-library>Retry</button>` : 'Loading library filters and file details…';
    const message = root.querySelector('.mq-movie-loading');
    if (message) message.innerHTML = String(status);
    else root.innerHTML = String(html`<div class="mq-wrap">${MQ.head({title:'Movies', meta:MQ.plural(bounded ? data.total : rows.length, 'movie')})}
      <div class="mq-muted mq-movie-loading" role="status">${status}</div>
      <div class="mq-grid" data-movie-preview>${rows.slice(0, 24).map(r => MQ.card(r, { quick:false, meta:r.year || '' }))}</div></div>`);
    root.querySelector('[data-retry-library]')?.addEventListener('click', () => location.reload());
    return true;
  }

  MQ.page({
    id: 'movies', title: 'Movies',
    async render(root, ws) {
      let pending = true;
      if (MQ.live && index) index.then(data => { if (pending && data && postersFirst() && root.isConnected) showIndex(root, data); });
      let data;
      try { data = await MQ.data('library-movies.json'); }
      catch (error) {
        if (MQ.live && index && postersFirst() && showIndex(root, await index, true)) return;
        throw error;
      } finally { pending = false; }
      const focused = root.querySelector('[data-movie-preview] a:focus')?.dataset.id;
      const libs = (ws.libraries || []).filter(l => l.kind === 'movie');
      /* One library of several: ?library=<id>; a row names its library by id or by name. */
      const lib = libs.find(l => l.id === MQ.param('library')) || (libs.length === 1 ? libs[0] : null);
      const all = MQ.rows(data);
      for (const row of all) row.sortKey = Object.hasOwn(row, 'titleRank') ? row.titleRank : sortTitle(row.title);
      /* The words a search finds a codec by beside its name (x264 finds H.264), from the server. */
      const words = data?.words || {};
      const rows = lib && libs.length > 1 ? all.filter(r => MQ.inSection(r, lib)) : all;
      const libraries = [...new Set(rows.flatMap(MQ.libraryKeys))];
      const total = rows.reduce((n, r) => n + (r.size || 0), 0);
      const since = new Date(MQ.now - 30 * DAY).toISOString();
      let studioIndex;
      const studioLink = r => {
        if (!r.studio) return '';
        return html`<a class="lib-link" href="#q=${encodeURIComponent(r.studio)}" data-studio="${r.studio}" data-tip="Browse studio">${r.studio}</a>`;
      };
      const collectionLink = r => {
        if (!r.collection) return '';
        if (r.collectionId) return html`<a class="lib-link" href="${MQ.link(r.collectionId)}">${r.collection}</a>`;
        return html`<a class="lib-link" href="#q=${encodeURIComponent(r.collection)}" data-q="${r.collection}" data-tip="Filter by collection">${r.collection}</a>`;
      };
      const genres = r => (r.genres?.length ? MQ.join(r.genres.slice(0, 3).map(g => filterLink('genre', g)), ', ') : none('No genres'));
      const stateCell = r => html`<span class="mq-inline" style="gap:6px">${MQ.stateDot(r.state)}${r.monitored === false ? html`<span class="faint" data-tip="Unmonitored">${icon('eyeoff', 'mq-icon--sm')}</span>` : ''}</span>`;
      const editionsCell = r => {
        const e = r.editions || [];
        if (!e.length) return '';
        if (e.length > 1) return html`<span data-tip="${e.join(', ')}">${MQ.plural(e.length, 'edition')}</span>`;
        return e[0] === 'Theatrical' ? none('Theatrical') : e[0];
      };

      const ratings = MQ.table.ratings(rows);
      const columns = [
        { key: 'title', label: 'Title', always: true, m: 'main', width: '30%', value: r => r.title, sortValue: r => r.sortKey, render: r => MQ.titleCell(r, genres(r), { plain: true }) },
        ...ratings.columns,
        { key: 'runtime', label: 'Runtime', type: 'num', cls: 'hide-md', render: r => (r.runtime ? fmt.dur(r.runtime) : '') },
        { key: 'quality', label: 'Quality', m: 'sub', value: r => r.resolution || 0, sortValue: r => (r.resolution || 0) * 10 + (r.hdr ? 1 : 0), render: r => (hasFile(r) ? MQ.quality(r) : r.files == null ? none('Unknown') : none('No file')) },
        { key: 'video', label: 'Video', cls: 'hide-lg c-dim', value: r => MQ.media.video(r.media?.[0]), render: r => MQ.media.cell(r.media, 'video') },
        { key: 'audio', label: 'Audio', cls: 'hide-lg c-dim', value: r => MQ.media.audio(r.media?.[0]) || r.audio || '', render: r => MQ.media.cell(r.media, 'audio') || r.audio || '' },
        { key: 'editions', label: 'Editions', cls: 'hide-lg', value: r => (r.editions || []).join(', '), sortValue: r => (r.editions || []).length * 100 + (r.editions?.[0] === 'Theatrical' ? 0 : 1), render: editionsCell },
        { key: 'files', label: 'Files', type: 'num', cls: 'hide-lg', tip: 'Files across editions', render: r => (r.files == null ? none('Unknown') : fmt.num(r.files)) },
        { key: 'size', label: 'Size', type: 'size', render: r => (r.size ? fmt.size(r.size) : '') },
        { key: 'added', label: 'Added', type: 'date', cls: 'hide-md c-dim', render: r => (r.added ? html`<span data-tip="${fmt.datetime(r.added)}">${fmt.date(r.added, true)}</span>` : '') },
        { key: 'state', label: 'Status', value: r => MQ.state(r.state).label, render: stateCell },
        { key: 'certification', label: 'Certification', optional: true, render: r => (r.certification ? html`<span class="mq-cert">${r.certification}</span>` : '') },
        { key: 'studio', label: 'Studio', optional: true, render: studioLink },
        { key: 'collection', label: 'Collection', optional: true, render: collectionLink },
        { key: 'library', label: 'Library', optional: libraries.length < 2, cls: 'c-dim', value: r => MQ.libraryKeys(r).map(id => libs.find(l => l.id === id)?.name || id).join(', ') },
        { key: 'profile', label: 'Quality profile', optional: true, cls: 'c-dim' },
        { key: 'group', label: 'Release group', optional: true, cls: 'c-dim' },
        { key: 'score', label: 'Score', type: 'num', optional: true, tip: 'Quality profile score' },
        { key: 'released', label: 'Released', type: 'date', optional: true, cls: 'c-dim' },
        { key: 'plays', label: 'Plays', type: 'num', optional: true, render: r => (r.plays ? fmt.num(r.plays) : none('0')) },
      ];
      const decades = [...new Set(rows.map(r => decade(r.year)).filter(Boolean))].sort().reverse();
      /* A view earns its tab when the library has rows for it. */
      const views = [
        { id: 'all', label: 'All' },
        { id: 'missing', label: 'Missing', tone: 'warn', filter: r => r.files != null && !hasFile(r) && r.state !== 'unreleased' && !r.nativeLibraries?.length },
        { id: 'below', label: 'Can be upgraded', filter: r => r.cutoffMet === false },
        { id: 'editions', label: 'Multiple editions', filter: r => (r.editions || []).length > 1 || r.files > 1 },
        { id: 'recent', label: 'Recently added', filter: r => r.added && r.added >= since, sort: { key: 'added', dir: 'desc' } },
        { id: 'unreleased', label: 'Not released', filter: r => r.state === 'unreleased' },
        { id: 'unmonitored', label: 'Unmonitored', filter: r => r.monitored === false },
      ].filter((v, i) => !i || rows.some(v.filter) || MQ.hash.get('view') === v.id);
      const facets = [
        ...ratings.facets,
        { key: 'resolution', label: 'Resolution', value: resKey, order: ['4K', '1080p', '720p', 'SD'] },
        { key: 'source', label: 'Source', sort: 'count' },
        ...MQ.media.facets(r => r.media),
        { key: 'genre', label: 'Genre', value: r => r.genres },
        { key: 'decade', label: 'Decade', value: r => decade(r.year), order: decades },
        { key: 'certification', label: 'Certification', sort: 'count' },
        { key: 'profile', label: 'Quality profile', sort: 'count' },
        { key: 'edition', label: 'Edition', value: r => r.editions, sort: 'count' },
        libraries.length > 1 && { key: 'library', label: 'Library', value: MQ.libraryKeys, labels: Object.fromEntries(libs.map(l => [l.id, l.name])) },
      ].filter(Boolean);

      root.innerHTML = String(html`<div class="mq-wrap">${MQ.head({
        title: lib?.name || 'Movies',
        meta: MQ.join([MQ.plural(rows.length, 'movie'), fmt.size(total || lib?.size)], ' · '),
        actions: html`<a class="mq-btn" href="${MQ.to('discover', null, { kind: 'movie' })}">${icon('plus', 'mq-icon--sm')}Add movie</a><button class="mq-btn mq-btn--icon" data-more aria-label="More actions" data-tip="More actions">${icon('more')}</button>`,
      })}<div id="lib"></div></div>`);

      const host = $('#lib', root);
      /* Bulk actions need write access to the movie manager: without onClick the table draws them as controls that cannot act. */
      const bulk = label => ({ label, needs: 'manager', kind: 'movie' });
      MQ.table(host, {
        id: '', rows, columns, views, facets, noun: 'movie', mode: 'grid', selectable: true, sort: { key: 'title', dir: 'asc' },
        searchPlaceholder: 'Filter by title, studio, release group, codec', terms: MQ.media.terms(words, rows.map(r => r.media)),
        search: r => `${r.title} ${r.year || ''} ${(r.genres || []).join(' ')} ${r.studio || ''} ${r.collection || ''} ${r.group || ''} ${(r.editions || []).join(' ')} ${MQ.media.text(r.media, words)}`,
        bulk: [
          { ...bulk('Search for upgrade'), icon: 'search' }, { ...bulk('Refresh metadata'), icon: 'refresh' },
          { ...bulk('Change quality profile'), icon: 'sliders' }, { ...bulk('Unmonitor'), icon: 'eyeoff' }, { ...bulk('Delete movies'), icon: 'trash', tone: 'bad' },
        ],
        rowHref: r => MQ.link(r.id),
        grid: r => MQ.card({ ...r, kind: 'movie' }, {
          flag: r.state === 'available' ? '' : undefined,
          meta: MQ.join([r.year, hasFile(r) ? MQ.quality(r) : html`<span>${MQ.state(r.state).label}</span>`], dot),
        }),
        api: `GET /api/v1/library/movies${lib && libs.length > 1 ? `?library=${lib.id}` : ''}`,
        empty: { title: 'No movies', icon: 'movie' },
      });

      if (focused) host.querySelector(`.mq-card[data-id="${CSS.escape(focused)}"]`)?.focus({preventScroll:true});

      /* Genre, studio and collection links inside a row filter this page instead of opening the row. */
      host.addEventListener('click', async e => {
        const studio = e.target.closest('a[data-studio]');
        if (studio) {
          e.preventDefault();
          studioIndex ||= (MQ.live ? MQ.api('/discover') : MQ.maybe('discover.json')).then(data => new Map((data?.studios || []).map(s => [s.name, s.key])));
          const key = (await studioIndex).get(studio.dataset.studio);
          if (key) location.assign(MQ.to('browse', {key}));
          else MQ.hash.set({q: studio.dataset.studio, page: null, view: null});
          return;
        }
        const f = e.target.closest('[data-f]');
        if (f) { e.preventDefault(); MQ.hash.set({ ['f.' + f.dataset.f]: f.dataset.v, page: null }); scrollTo({ top: 0 }); return; }
        const q = e.target.closest('a[data-q]');
        if (q) { e.preventDefault(); MQ.hash.set({ q: q.dataset.q, page: null, view: null }); scrollTo({ top: 0 }); }
      });
      $('[data-more]', root).addEventListener('click', e => MQ.menu(e.currentTarget, [
        { label: 'Scan library', icon: 'refresh', disabled: true, tip: MQ.needTip('manager', 'movie') },
        { label: 'Refresh metadata', icon: 'refresh', disabled: true, tip: MQ.needTip('manager', 'movie') },
        { label: 'Search missing', icon: 'search', disabled: true, tip: MQ.needTip('manager', 'movie') },
        '-',
        { label: 'Wanted movies', icon: 'search', href: MQ.to('activity', null, { tab: 'wanted', kind: 'movie' }) },
        { label: 'Quality profiles', icon: 'rules', href: MQ.to('rules') },
        { label: 'Library settings', icon: 'settings', href: MQ.to('settings', null, { tab: 'libraries' }) },
      ], { align: 'end' }));
    },
  });
})();
