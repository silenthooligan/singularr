/* Desktop acquisition decisions. A route is evidence for one revision, never
   a request for a search, a grab or a change of download client. */
(() => {
  'use strict';
  const { $, html, fmt } = MQ;
  const one = rows => rows.length === 1 ? rows[0] : null;
  const read = url => MQ.send('GET', url, undefined, AbortSignal.timeout(25000), {cache:'no-store'});
  const stamp = value => new Date(value).toLocaleString();
  const link = (text, hash) => html`<a class="mq-link" href="#${new URLSearchParams(hash).toString()}">${text}</a>`;
  const service = (id, name, context = {}) => link(name, {tab:'integrations', ...context, open:id});
  function guide(d, choices) {
    const managed = d.editable === false;
    const connected = d.integrations.some(i => i.group === 'downloads' && i.configured !== false);
    return html`<section class="ar-install" aria-labelledby="ar-guide">
      <div class="ar-install-title"><h3 id="ar-guide">Installation guide</h3>
        <span>${managed ? 'Server setup' : 'In-app setup'}</span></div>
      <ol class="ar-steps">
        <li><b>Run a download client</b><p>Use qBittorrent, Transmission or Deluge for torrents, SABnzbd or NZBGet for Usenet. Run it separately and enable its web interface.</p></li>
        <li><b>${managed ? 'Configure on the server' : 'Connect to Singularr'}</b><p>${managed ?
          'Choose a client below for its configuration. Apply it to the workspace, then return here and run Test.' :
          'Choose a client below. Enter its address and credentials, save the connection and run Test.'}</p></li>
        <li><b>Check the library</b><p>Check send access, the download category and the completed folder. Usenet requires a category. <span data-ar-folders></span></p></li>
      </ol>
      ${choices}
      <p class="ar-hint">${connected ? 'Use the existing connection to keep its queue history.' : html`<b>No download client</b> connected directly to Singularr.`} For Radarr or Sonarr, configure the client in that app.</p>
    </section>`;
  }

  function sourceRows(data, n, l, search) {
    if (!n.sources.length) return html`<p>No direct sources configured. Add a Newznab or Torznab endpoint below.</p>`;
    return html`<div class="ar-list">${n.sources.map(s => {
      // Search results namespace the raw direct indexer ID with feed-.
      const row = one(data.rows.filter(x => 'feed-' + x.id === s.source && x.revision === s.revision && x.protocol === s.protocol));
      if (!row) return html`<section>Source changed. Reload Indexers to review the current settings.</section>`;
      const quota = data.collectors.get(row.id);
      const media = l.kind === 'movie' ? 'Movies' : 'Episodes';
      const live = s.liveBlock || (!s.acceptsKind ? media + ' excluded' : !s.enabled ? 'Disabled' :
        s.configuredForSearch ? (search.state === 'ready' ? 'Eligible for a live search' : 'Source configured · library search ' + search.state) : 'Search unavailable');
      return html`<section><b>${row.name}</b>
        <small>${s.protocol === 'torznab' ? 'Torznab · Torrents' : 'Newznab · Usenet'} · ${media} ${s.acceptsKind ? 'included' : 'excluded'}</small>
        <span>${live}</span>
        ${s.configuredForSearch ? html`<small>Capabilities and a free slot are checked at search time. Up to ${s.searchJobLimit} sources per search.</small>` : ''}
        <span>Recent collection · ${s.collection === 'off' ? 'Off' : !s.enabled ? 'Paused · source disabled' : s.collection === 'recent' ? 'On' : fmt.cap(s.collection)}</span>
        ${s.lastCollection ? html`<small>Last collected ${stamp(s.lastCollection)}</small>` : ''}
        ${s.collectionGap ? html`<small class="tone-warn">Coverage gap since ${stamp(s.collectionGap)}</small>` : ''}
        ${s.cooldownUntil ? html`<small class="tone-warn">Rate limited until ${stamp(s.cooldownUntil)}</small>` : ''}
        ${s.backgroundBudget === false ? html`<small>Polling allowance exhausted</small>` : ''}
        ${quota?.liveRemaining != null ? html`<small>Shared account · ${quota.liveRemaining} live queries left · ${quota.used} of ${quota.dailyLimit} daily</small>` : ''}
      </section>`;
    })}</div>`;
  }

  function clients(data, report, samples) {
    const n = report.native, library = report.library;
    const category = MQ.caller.kind === 'owner' && n.category || (n.categorySet ? 'Set by owner' : '');
    return html`<div class="ar-list">${['torrent','usenet'].map(protocol => {
      const label = protocol === 'torrent' ? 'Torrent' : 'Usenet';
      const step = library.submission[protocol];
      const rows = n.clients.filter(c => c.protocol === protocol);
      const selected = one(rows.filter(c => c.selected));
      if (!selected) return html`<section><b>${label}</b><span>${rows.length && rows.every(c => !c.adds) ? 'Queue only · adding releases unsupported' : 'No compatible client'}</span>
        <small>${rows.length ? 'Review the client connectors.' : 'Connect an external client for this protocol.'}</small></section>`;
      const id = selected.client.service;
      const i = one(data.integrations.filter(x => x.id === id && x.group === 'downloads'));
      const destination = one(samples.filter(x => x.observer === id && x.purpose === 'downloads'));
      const state = selected.client.state;
      const serviceState = !i ? 'Service unavailable' : i.configured === false || i.state === 'off' ? 'Disabled' :
        state === 'unavailable' || i.state === 'down' ? 'Offline' : state === 'stale' ? 'Stale' :
          state === 'observed' && i.state === 'ok' ? 'Online' : 'Unverified';
      const grant = one((i?.actions || []).filter(a => a.id === 'grab'));
      const permitted = selected.serviceGranted && grant?.access === 'act';
      const access = !selected.adds ? 'Queue only' : !selected.callerGranted ? 'Send permission required' :
        !grant ? 'Send access unverified' : !permitted ? 'Read-only' : 'Send permitted';
      const ready = serviceState === 'Online' && selected.adds && selected.callerGranted && permitted &&
        step.state === 'ready' && (protocol !== 'usenet' || n.categorySet);
      const reason = ready ? 'Ready to submit' : step.reason === 'categoryRequired' ? 'Category required' :
        serviceState !== 'Online' ? 'Check the connection' : step.state === 'ready' ? 'Check send access' : step.next;
      return html`<section><b>${label} · ${i ? service(id, i.name, {role:'downloads', library:library.definitionId}) : id}</b>
        <small>First configured client that accepts ${protocol === 'torrent' ? 'torrents' : 'Usenet jobs'}.</small>
        <span>${serviceState} · ${access}</span><strong data-ready="${ready}">${reason}</strong>
        <span>Category · ${category || (protocol === 'torrent' ? 'Client default' : 'Required')}</span>
        <span>Completed downloads</span>${destination?.path ? html`<code>${destination.path}</code>` : html`<small>Client path unavailable</small>`}
        ${rows.length > 1 ? html`<small>Other clients do not take over this send.</small>` : ''}</section>`;
    })}</div>`;
  }

  function decisions(data, report, samples, sources, l) {
    const n = report.native, library = report.library;
    if (!n) return html`<p>Singularr route unavailable. Review the library settings.</p>`;
    const folders = link('Library folders', {tab:'folders', library:l.id});
    const next = sources ? link('Download clients', {tab:'integrations', role:'downloads', library:l.id}) :
      link('Indexers', {tab:'indexers', library:l.id});
    const search = library.search, placement = library.import;
    return html`<div class="ar-decision">
      <div><b>Search · ${fmt.cap(search.state)}</b><small>${search.next}</small></div>
      <div><b>Import · ${placement.reason === 'placementUnverified' ? 'Awaiting placement check' : fmt.cap(placement.state)}</b>
        <small>${placement.next}</small></div>
      <div>${next}${folders}</div></div>
      ${sources ? sourceRows(data, n, l, search) : clients(data, report, samples)}
      <small>Review a release on the title before sending it. This check does not start a search or download.</small>`;
  }

  MQ.acquisitionRoutes = (host, mode, data, choices = '') => {
    const sources = mode === 'sources';
    host.innerHTML = String(html`<div class="ar">
      ${sources ? html`<p>Test checks the endpoint or login. Live search asks for a specific title. Collected releases are saved from earlier checks. Sources sharing an account draw from the same allowance. Prowlarr and Jackett are optional.</p>` : guide(data, choices)}
      ${sources ? '' : html`<h3 class="ar-library-heading">Who handles downloads?</h3>`}
      <div class="ar-pick"><label class="mq-field">Library<select data-ar-library class="mq-input"></select></label>
        <button class="mq-btn mq-btn--sm" type="button" data-ar-refresh>Refresh route</button></div>
      <div data-ar-result aria-live="polite"></div></div>`);
    const picker = $('[data-ar-library]',host), refresh = $('[data-ar-refresh]',host), out = $('[data-ar-result]',host);
    const folderLink = $('[data-ar-folders]', host);
    let generation = 0;
    const load = async requested => {
      const ticket = ++generation;
      const current = () => ticket === generation && out.isConnected;
      const message = text => { out.textContent = text; };
      folderLink?.replaceChildren();
      message('Checking the library…');
      if (!MQ.permits('library')) {
        picker.disabled = true;
        return message('Library access required to view search and download routes.');
      }
      const inventory = await read('/libraries');
      if (!current()) return;
      if (!inventory.ok || !Array.isArray(inventory.data?.libraries)) return message('Libraries unavailable. Refresh the route.');
      const libs = inventory.data.libraries.filter(MQ.librarySetup.media);
      const l = requested ? one(libs.filter(x => x.id === requested)) : libs[0];
      picker.replaceChildren(...libs.map(x => new Option(MQ.choiceName(x, libs), x.id)));
      picker.disabled = !libs.length;
      if (!l) {
        picker.value = '';
        out.innerHTML = String(html`<p>${requested ? 'Library unavailable. Choose a current library.' : 'Add a movie or show library to see its route.'} ${link('Libraries',{tab:'libraries'})}</p>`);
        return;
      }
      picker.value = l.id;
      if (l.management === 'connected' || (l.manager && (!l.management || l.management === 'discovery'))) {
        const services = await read('/integrations');
        if (!current()) return;
        const available = services.ok && Array.isArray(services.data?.integrations);
        const type = l.kind === 'movie' ? 'radarr' : 'sonarr';
        const manager = available && l.manager && one(services.data.integrations.filter(x => x.id === l.manager && x.type === type));
        const state = !available ? 'Services unavailable' : !manager ? 'Manager missing' :
          manager.configured === false || manager.state === 'off' ? 'Manager disabled' :
            manager.state === 'down' ? 'Manager offline' : manager.state !== 'ok' ? 'Manager unverified' : '';
        const label = type === 'radarr' ? 'Radarr' : 'Sonarr';
        const name = manager && (manager.name || manager.id);
        const title = manager && (name.toLowerCase() === type ? label : label + ' · ' + name);
        out.innerHTML = String(html`<div class="ar-owner"><b>Managed by ${manager ? service(l.manager, title, {role:'catalog'}) : label + ' · ' + state}</b>
          ${MQ.librarySetup.canGuide(l, inventory.data) ? link('Switch manager', {tab:'libraries',switchManager:l.id}) : ''}</div>
          ${state ? html`<p>${manager ? state + '. ' : ''}Review ${link('Radarr and Sonarr', {tab:'integrations', role:'catalog'})} and the library assignment. Avoid sending a second copy.</p>`
            : html`<p>${label} searches, sends downloads and imports files. Manage its download client there. A connection here can show the queue. Singularr does not submit a second copy.</p>`}`);
        return;
      }
      if (!l.ownerDefined || l.management !== 'native') {
        const configure = MQ.librarySetup.canGuide(l, inventory.data);
        out.innerHTML = String(html`<p>Singularr does not manage this library yet. ${configure ? link('Use Singularr', {tab:'libraries', native:l.id}) : link('Library details', {tab:'libraries', open:l.id})}</p>`);
        return;
      }
      if (folderLink) folderLink.innerHTML = String(link('Review folders', {tab:'folders', library:l.id}));
      if (!MQ.permits('acquire')) return message('Acquire access required to verify this route.');
      const checks = await read('/libraries/readiness');
      if (!current()) return;
      const row = checks.ok && Array.isArray(checks.data?.records) && one(checks.data.records.filter(x => x.definitionId === l.id));
      if (!row || row.identity !== 'active' || row.kind !== l.kind || row.mode !== 'native' || !Number.isSafeInteger(row.revision)) {
        return message('Current library settings unavailable. Refresh the route.');
      }
      const [response, storage, services, limits] = await Promise.all([
        read('/libraries/' + encodeURIComponent(l.id) + '/routes?revision=' + row.revision),
        !sources && MQ.caller.kind === 'owner' ? read('/storage/preflight') : null,
        sources ? read('/indexers') : read('/integrations'),
        sources ? read('/release-inbox/sources') : null,
      ]);
      if (!current()) return;
      const report = response.data, observed = report?.library;
      if (!response.ok || !observed || observed.definitionId !== row.definitionId || observed.identity !== 'active' ||
          observed.revision !== row.revision || observed.mode !== row.mode || observed.kind !== row.kind) {
        return message(response.status === 403 ? 'Access to this route is restricted.' : 'Route changed or unavailable. Refresh the route.');
      }
      if (!services.ok || !Array.isArray(sources ? services.data : services.data?.integrations)) {
        return message('Current service settings unavailable. Refresh the route.');
      }
      const currentData = sources ? {rows:services.data, collectors:new Map((limits.ok && Array.isArray(limits.data) ? limits.data : []).map(x => [x.id, x]))}
        : {integrations:services.data.integrations.map(i => ({...i, group:i.group || data.typeMap.get(i.type)?.group}))};
      const samples = storage?.ok && Array.isArray(storage.data?.rows) ? storage.data.rows : [];
      out.innerHTML = String(decisions(currentData, report, samples, sources, l));
    };
    const select = id => {
      const run = load(id), ticket = generation;
      run.catch(() => { if (ticket === generation && out.isConnected) out.textContent = 'Could not verify this route. Refresh the route.'; });
    };
    let requested;
    const follow = () => {
      if (!out.isConnected) { removeEventListener('mq:hash', follow); return; }
      const next = MQ.hash.get('library') || '';
      if (requested === next) return;
      requested = next;
      select(next);
    };
    picker.onchange = () => MQ.hash.set({library:picker.value});
    refresh.onclick = () => select(picker.value || requested);
    addEventListener('mq:hash', follow);
    follow();
  };
})();
