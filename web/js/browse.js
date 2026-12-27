/* Movies and Shows share the table's remote page, filter and selection protocol. */
MQ.libraryBrowse = (kind, library, loaded) => {
  function path(s, ids = false) {
    const params = new URLSearchParams({ view: s.view, sort: s.sort.key, dir: s.sort.dir, page: s.page, size: s.size });
    if (s.q) params.set('q', s.q);
    if (library) params.set('library', library);
    if (Object.keys(s.f).length) params.set('filters', JSON.stringify(s.f));
    if (ids) params.set('select', 'ids');
    if (ids || s.facets === false) params.set('facets', 'false');
    return '/library/' + kind + 's/browse?' + params;
  }
  return {
    api: s => ({ req: 'GET /api/v1' + path(s) }),
    loaded,
    async page(s, signal) {
      const reply = await MQ.fetchJson(path(s), { tries: 1, cache: 'no-store', signal });
      if (reply?.ready === false) return { ready: false };
      if (reply?.ready !== true || !Array.isArray(reply.rows) || !Array.isArray(reply.columns)
          || !Array.isArray(reply.sources) || !Number.isSafeInteger(reply.total) || !Number.isSafeInteger(reply.libraryTotal))
        throw new Error(`Incomplete ${kind} browse response`);
      return { ...reply, rows: MQ.rows(reply) };
    },
    async ids(s, signal) {
      const reply = await MQ.fetchJson(path(s, true), { tries: 1, cache: 'no-store', signal });
      if (!reply?.ready || !Array.isArray(reply.ids) || reply.ids.length !== reply.total)
        throw new Error(`Incomplete ${kind} selection`);
      return reply.ids;
    },
  };
};

/* Keep the scope visible even while a slow catalog page is loading. */
MQ.libraryContext = (root, ws, kind, libs, selected) => {
  if (!MQ.live || !matchMedia('(min-width: 901px)').matches) return;
  const { html, $, fmt, icon } = MQ;
  const page = kind === 'movie' ? 'movies' : 'shows';
  const all = kind === 'movie' ? 'All movies' : 'All shows';
  const current = libs.find(l => l.id === selected);
  const host = MQ.el(html`<section class="mq-panel lb-scope" aria-label="Library settings">
    <label><span>Library</span><select class="mq-input">
      <option value="">${all}</option>
      ${libs.map(l => html`<option value="${l.id}">${MQ.choiceName(l, libs)}</option>`)}
      ${selected && !current ? html`<option value="${selected}">Unknown library</option>` : ''}
    </select></label>
    <div data-library-facts></div>
    <nav aria-label="Library shortcuts"></nav>
  </section>`);
  $('#lib', root).before(host);
  const picker = $('select', host);
  picker.value = selected || '';
  picker.onchange = () => location.assign(MQ.to(page, { library: picker.value }));
  const text = (label, value) => html`<div><span>${label}</span><strong>${value}</strong></div>`;
  function draw(list, waiting) {
    const item = current && list?.find(l => l.kind === kind && l.id === selected);
    const mode = item?.management || current?.management;
    const native = mode ? mode === 'native' : Number.isSafeInteger(current?.nativeSearchRevision);
    const manager = item ? item.manager : current?.manager;
    const connected = manager && !native && mode !== 'catalog';
    const service = connected && ws.integrations?.find(i => i.id === manager);
    const who = native ? 'Singularr' : connected ? service?.name || manager :
      mode === 'catalog' ? 'Catalog only' : current ? 'Media server' : '';
    const profile = connected && !item?.ownerDefined && !(item?.configured && mode === 'connected') ? null : item?.profile;
    const profileName = ws.profiles?.find(p => p.id === profile)?.label || profile;
    const setup = MQ.permits('settings');
    const link = (url, label) => html`<a class="mq-link" href="${url}">${label}</a>`;
    const until = waiting ? 'Loading...' : 'Unavailable';
    const when = item?.scanned;
    const facts = $('[data-library-facts]', host);
    const nav = $('nav', host);
    if (selected && !current) {
      facts.innerHTML = String(html`<span role="status">Library unavailable. Choose a different library.</span>`);
    } else if (!current) {
      const count = libs.filter(l => l.management === 'native' || Number.isSafeInteger(l.nativeSearchRevision)).length;
      facts.innerHTML = String(html`${text('Sources', MQ.plural(libs.length, 'library', 'libraries'))}
        ${text('Singularr', count ? MQ.plural(count, 'library', 'libraries') : 'No destinations')}
        ${text('Quality profile', 'Per title')}`);
    } else {
      const status = service?.state === 'down' ? ' · Offline' : '';
      const owner = connected && setup ? link(MQ.to('settings', null, {tab:'integrations', open:manager}), who + status) : who + status;
      const value = profileName && setup ? link(MQ.to('rules', null, {tab:'profiles', profile}), profileName) : profileName;
      facts.innerHTML = String(html`${text('Managed by', owner)}
        ${text('Quality profile', value || (item ? connected ? 'Per title' : 'None selected' : until))}
        ${text(item?.ownerDefined ? 'Last scan' : 'Last sync', when ? html`<time datetime="${when}" title="${fmt.datetime(when)}">${fmt.rel(when)}</time>` : item ? 'Not reported' : until)}`);
    }
    const wanted = connected || (!selected && libs.some(l => l.manager && !['native','catalog'].includes(l.management) && !Number.isSafeInteger(l.nativeSearchRevision)));
    nav.innerHTML = String(html`${wanted && MQ.permits('acquire') ? link(MQ.to('activity', null, { tab: 'wanted', kind }), 'Manager wanted list') : ''}
      ${setup ? html`<a class="mq-btn mq-btn--sm" href="${current ? MQ.to('settings', null, {tab:'integrations',view:'paths',check:current.id}) : MQ.to('settings', null, {tab:'libraries'})}">${icon(current ? 'check' : 'settings', 'mq-icon--sm')}${current ? 'Check library' : 'Libraries'}</a>` : ''}`);
  }
  const note = MQ.el(html`<p class="mq-section-note lb-wanted" hidden>Monitored titles with a known gap or a score below cutoff. ${kind === 'show' ? 'Singularr checks aired episodes using saved season data. ' : ''}Open a title to check each library before searching.</p>`);
  host.after(note);
  if (current) host.after(MQ.el(html`<p class="mq-section-note lb-coverage">Status and monitoring follow this library. File sizes, formats and scores can include copies from other libraries.</p>`));
  const explain = () => {
    if (!host.isConnected) removeEventListener('mq:hash', explain);
    else note.hidden = MQ.hash.get('view') !== 'wanted';
  };
  addEventListener('mq:hash', explain);
  explain();
  draw(null, true);
  if (current && MQ.permits('library')) {
    MQ.send('GET', '/libraries', undefined, undefined, {cache:'no-store'}).then(r => {
      if (!host.isConnected) return;
      draw(r.ok && Array.isArray(r.data?.libraries) ? r.data.libraries : null, false);
    });
  } else if (current) draw(null, false);
};

MQ.libraryTitle = (id, library) => library && MQ.live && matchMedia('(min-width: 901px)').matches
  ? MQ.to('title', { id, library }) : MQ.link(id);
