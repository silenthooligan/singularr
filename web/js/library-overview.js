/* A library check is separate from a title search, a transfer and a playback session. */
(() => {
  'use strict';
  const {html, $, fmt} = MQ;
  const local = hash => '#' + new URLSearchParams(hash);
  const get = path => MQ.send('GET', path, undefined, AbortSignal.timeout(20000), {cache:'no-store'});
  const one = rows => rows.length === 1 ? rows[0] : null;
  const mode = l => l.management === 'native' ? 'Native' : l.management === 'catalog' ? 'Catalog only' :
    l.manager || l.management === 'connected' ? 'Connected' : 'Unassigned';
  const setup = l => local({tab:'libraries',library:l.id});
  const check = l => local({tab:'integrations',view:'paths',check:l.id});
  const folders = l => local({tab:'folders',library:l.id});
  const sources = l => local({tab:'indexers',library:l.id});
  const clients = l => local({tab:'integrations',role:'downloads',library:l.id});
  const assigned = (l, services) => l.manager && services && one(services.filter(i =>
    i.id === l.manager && i.type === (l.kind === 'show'?'sonarr':'radarr')));
  const manager = (l, services) => local({tab:'integrations',role:'catalog',...(assigned(l,services) ? {open:l.manager} : {})});
  const wanted = l => MQ.to('activity',null,{tab:'wanted',kind:l.kind,[l.kind === 'show' ? 'seriesLibrary' : 'backlogLibrary']:l.id});
  const sameSection = (l,row) => row.link !== 'matched' || (row.observed?.section && row.observed.section === l.plexKey &&
    row.observed.kind === l.kind && row.observed.source && row.observed.machine &&
    row.sourceLibrary === (l.ownerDefined ? l.sourceLibrary : l.id));
  const server = () => local({tab:'integrations',role:'server'});
  const profile = l => MQ.to('rules',null,{tab:'profiles',profile:l.profile});
  const edit = l => local({tab:'libraries',library:l.id,open:l.id});
  const direct = (href,label) => html`<a class="mq-link" href="${href}">${label}</a>`;
  const problem = (task, why, label, href) => ({task, why, label, href});
  const routeError = l => problem('Refresh library settings', 'The saved route changed or could not be verified.', 'Review folders', folders(l));
  const unavailable = l => problem('Check access', 'Library checks are unavailable. Reload or ask the owner to check access.', 'Library details', edit(l));

  function acquisition(l, row, native, services) {
    if (!Array.isArray(native?.sources) || !Array.isArray(native.clients)) return routeError(l);
    const protocols = new Set(native.sources.filter(s => s.enabled && s.configuredForSearch && s.acceptsKind && !s.liveBlock)
      .map(s => ({torznab:'torrent',newznab:'usenet'})[s.protocol]).filter(Boolean));
    if (!protocols.size) return problem('Set up search','No direct indexer is eligible for live search for this library.','Check indexers',sources(l));
    if (!services) return problem('Check download clients','The service list is unavailable.','Review clients',clients(l));
    const works = protocol => {
      const c = one(native.clients.filter(x => x.protocol === protocol && x.selected));
      const i = c && one(services.filter(x => x.group === 'downloads' && x.id === c.client?.service));
      return c?.adds && c.client?.state === 'observed' && c.callerGranted && c.serviceGranted &&
        i?.state === 'ok' && i.configured !== false && i.actions?.some(a => a.id === 'grab' && a.access === 'act') &&
        row.submission?.[protocol]?.state === 'ready' && (protocol !== 'usenet' || native.categorySet);
    };
    if (![...protocols].some(works)) {
      const reason = protocols.size === 1 && protocols.has('usenet') && !native.categorySet ?
        'Set the Usenet category for this library.' : 'No verified client can receive a release from the eligible indexers. Check the protocol, connection and send access.';
      return problem('Connect the downloader',reason,'Check download clients',clients(l));
    }
    const reported = (r,id) => r?.observer === id && r.stale === false && r.pathReported === true;
    // Download clients can name their folder without reporting filesystem access.
    const clientPath = c => reported(c.completedRoot,c.client.service) && c.completedRoot.visible !== false;
    const selected = native.clients.filter(c => c.selected && protocols.has(c.protocol) && works(c.protocol));
    const downloads = native.workspaceDownloads;
    const visible = reported(downloads,'Singularr') && downloads.visible === true;
    if (!visible || !selected.some(clientPath)) {
      const sample = !visible ? downloads : selected[0]?.completedRoot;
      const issue = sample?.stale ? 'The completed downloads check is stale.' : sample?.visible === false ?
        'The completed downloads folder is not visible.' : 'The completed downloads folder has not been verified.';
      return problem('Verify completed downloads',issue,'Review folders',folders(l));
    }
    const step = row.import;
    if (step?.reason !== 'placementUnverified' && step?.state !== 'ready') {
      const why = {workerMissing:'The separate placement service is missing.',placementReadOnly:'The placement service needs write access.',
        mountChanged:'The destination mount changed.',destinationRequired:'Choose an import destination.',downloadRootMissing:'Set the completed downloads mount.',
        restoreHold:'The workspace is on hold after a restore.'}[step?.reason] || step?.next || 'Import checks are unavailable.';
      return problem('Check import',why,'Review folders',folders(l));
    }
    if (!native.downloadRootConfigured || !native.workerConfigured || !native.placementGranted ||
        !native.destinations?.length || native.destinations.some(d => d.storageBlock || !d.mountMatches || d.competingLibrary || d.overlapsDownloads)) {
      return problem('Verify storage','Check destination mounts, conflicts and placement worker access.','Review folders',folders(l));
    }
  }

  function decide(l, row, route, services, delivery, inventory, missingHistory) {
    const path = mode(l);
    const guide = MQ.librarySetup.canGuide(l,inventory);
    const assign = () => problem('Choose who manages this library',path === 'Catalog only' ?
      'Catalog only. Search and import are disabled.' : 'Choose a manager, quality profile and download folder.',
      guide ? 'Use Singularr' : 'Library details',guide ? local({tab:'libraries',library:l.id,native:l.id}) : edit(l));
    if (!row) return unavailable(l);
    if (!['active','sectionOnly'].includes(row.identity) || row.link === 'ambiguous' ||
        (l.ownerDefined && row.identity !== 'active') || !sameSection(l,row) ||
        (row.mode && l.management && row.mode !== l.management && l.management !== 'discovery')) return routeError(l);
    if (path === 'Connected') {
      const service = assigned(l,services);
      if (!service || row.manager !== l.manager || row.search?.state !== 'delegated' || service.configured === false || service.state !== 'ok') {
        return problem('Check the connected manager', row.search?.state === 'restricted' ? 'Acquire access is required.' :
          !services ? 'Service list unavailable.' : !service ? 'No matching manager configured.' : 'Check the assignment, connection and sync.',
          'Review manager',manager(l,services));
      }
      if (!l.managerLibrary) return problem('Check the library assignment','Sync the manager and choose its library before checking titles.','Review assignment',edit(l));
      return {task:'Check a title',why:`${l.kind === 'movie' ? 'Radarr' : 'Sonarr'} handles monitoring, search and import. Review the handoff for one title.`,label:'Check library',href:check(l)};
    }
    if (path !== 'Native' || !l.ownerDefined) return assign();
    if ([row.import,row.submission?.torrent,row.submission?.usenet].some(s => s?.reason === 'restoreHold')) {
      return problem('Review the restore hold','Submission and import are paused after a restore.',
        MQ.caller?.kind === 'owner' ? 'Review restore' : 'Library details',MQ.caller?.kind === 'owner' ? MQ.to('resume') : edit(l));
    }
    if (!['matched','unbound'].includes(row.link)) return problem('Review the media server section',row.discovery?.next || 'No confirmed media server section.','Review folders',folders(l));
    if (l.scanRefused) return problem('Review the last scan','Most files of a folder are gone.','Library details',edit(l));
    if (l.unnamed) return problem('Choose missing titles',MQ.plural(l.unnamed,'folder') + ' without a title.','Review folders',edit(l));
    if (l.unread) return problem('Check damaged files',MQ.plural(l.unread,'file') + ' cannot be read.','Review files',edit(l));
    if (!l.profile || row.search?.reason === 'profileUnavailable') return problem('Choose a quality profile','A usable profile is required for search.',l.profile?'Review profile':'Library details',l.profile?profile(l):edit(l));
    if (!l.roots?.length) return problem('Choose a destination','No import folder is assigned.','Review folders',folders(l));
    if ([row.monitoring,row.search].some(s => !s || s.state !== 'ready')) {
      const step = [row.monitoring,row.search].find(s => s?.state !== 'ready');
      return problem('Check monitoring and search',step?.next || 'Library search settings unavailable.','Library details',edit(l));
    }
    if (!route) return routeError(l);
    const block = acquisition(l,row,route.native,services);
    if (block) return block;
    if (row.link === 'matched' && row.discovery?.state !== 'ready') return problem('Check the media server',row.discovery?.next || 'No current section observation.','Review media server',server());
    if (missingHistory) return problem('Check delivery history','History unavailable. Confirm the last attempt before submitting again.','Download history',MQ.to('activity',null,{tab:'history'}));
    if (delivery && ['bad','warn'].includes(delivery.state[1])) return problem(delivery.state[0],delivery.state[2],'Review receipt',delivery.href);
    return {task:'Check a title',why:'Library checks passed. A specific release, final placement and playback still need confirmation.',label:'Check library',href:check(l)};
  }

  function coverage(l, result) {
    if (mode(l) !== 'Native' || !l.ownerDefined) return 'Available with Singularr management';
    const d = result?.data;
    if (!result?.ok || d?.library !== l.id || !Array.isArray(d.files)) return 'Unavailable';
    if (!d.files.length) return 'No files reported';
    const states = d.files.map(f => MQ.subtitleAssessment(f,{lang:'en',forced:false}).state);
    const count = state => states.filter(x => x === state).length;
    const unknown = count('Unknown') + count('Unreadable');
    return `${count('Missing')} missing · ${unknown} unknown · ${states.length} checked${d.more?' on first page':''}`;
  }

  async function load(l) {
    const [r,snapshot] = await Promise.all([get('/libraries/readiness'), get('/libraries')]);
    const currentLibrary = snapshot.ok && Array.isArray(snapshot.data?.libraries) &&
      one(snapshot.data.libraries.filter(x => x.id === l.id));
    if (!currentLibrary || ['kind','manager','managerLibrary','management','profile','ownerDefined','sourceLibrary','plexKey','roots','canConfigure']
      .some(key => JSON.stringify(currentLibrary[key]) !== JSON.stringify(l[key]))) return {changed:true};
    const row = r.ok && Array.isArray(r.data?.records) && one(r.data.records.filter(x => x.kind === l.kind && x.identity !== 'archived' &&
      (l.ownerDefined ? x.definitionId === l.id : x.sourceLibrary === l.id && !x.definitionId)));
    if (!row) return {};
    if (!sameSection(l,row)) return {changed:true};
    const native = l.ownerDefined && mode(l) === 'Native' && row.mode === 'native' && row.identity === 'active';
    const params = new URLSearchParams({revision:row.revision});
    if (MQ.permits('processing')) params.set('processing','true');
    const [response, inventory, subtitles, receipts] = await Promise.all([
      native && MQ.permits('acquire') && Number.isSafeInteger(row.revision) ? get(`/libraries/${encodeURIComponent(l.id)}/routes?${params}`) : null,
      get('/integrations'),native ? get('/library/subtitles?library=' + encodeURIComponent(l.id)) : null,
      native && MQ.delivery.enabled() ? MQ.delivery.page({library:l.id}).catch(() => null) : null,
    ]);
    const current = response?.data?.library;
    const route = response?.ok && current?.definitionId === l.id && current.kind === l.kind && current.identity === 'active' &&
      current.mode === row.mode && current.revision === row.revision ? response.data : null;
    if (route && (row.sourceLibrary !== current.sourceLibrary || current.link !== row.link ||
        MQ.librarySetup.key(row.observed) !== MQ.librarySetup.key(current.observed))) return {changed:true};
    const services = inventory.ok && Array.isArray(inventory.data?.integrations) ? inventory.data.integrations : null;
    const d = receipts?.items?.find(x => x.libraryId === l.id && x.kind === l.kind);
    const delivery = d && {title:d.title, state:MQ.delivery.status(d), href:MQ.to('activity',null,{tab:'history',delivery:d.act})};
    const missingHistory = native && MQ.delivery.enabled() && (!receipts || (!d && receipts.total !== 0));
    return {row:route?.library || row,route,services,subtitles,delivery,missingHistory};
  }

  MQ.libraryOverview = (host,inventory,intName,profName) => {
    const libs = inventory.libraries.filter(MQ.librarySetup.media);
    if (!libs.length) {
      host.innerHTML = String(html`<p>No movie or series library yet. ${inventory.canCreate ? 'Add a library to choose folders and a quality profile.' : 'Ask the owner to add a library.'}</p>`);
      return;
    }
    host.innerHTML = String(html`<section class="lo" aria-label="Library overview">
      <div class="lo-head"><a class="mq-link" href="#tab=libraries" data-all-libraries>← All libraries</a><label><span class="sr">Library</span><select class="mq-select" data-overview-pick>
        ${libs.map(l => html`<option value="${l.id}">${l.name} · ${MQ.librarySetup.owner(l,intName)}${libs.some(x => x.id !== l.id && x.name === l.name) ? ' · ' + l.id : ''}</option>`)}
      </select></label><button type="button" class="mq-btn mq-btn--sm" data-overview-refresh>Recheck</button></div>
      <div data-overview-body aria-live="polite"></div></section>`);
    const pick = $('select',host), body = $('[data-overview-body]',host);
    let last, request = 0;
    async function draw() {
      const id = MQ.hash.get('library'), ticket = ++request;
      if (!id) { last = null; body.replaceChildren(); return; }
      last = pick.value = id;
      const l = one(libs.filter(x => x.id === id));
      if (!l) { body.textContent = 'Library unavailable. Choose another library.'; return; }
      body.textContent = 'Checking this library…';
      const {row,route,services,subtitles,delivery,changed,missingHistory} = await load(l).catch(() => ({}));
      if (!host.isConnected || ticket !== request) return;
      if (changed) {
        body.innerHTML = String(html`<p>Library settings changed or are unavailable. <button type="button" class="mq-link">Reload Libraries</button></p>`);
        $('button',body).onclick = () => location.reload();
        return;
      }
      const next = decide(l,row,route,services,delivery,inventory,missingHistory);
      const connected = mode(l) === 'Connected';
      const who = MQ.librarySetup.owner(l,intName);
      const type = l.kind === 'movie' ? 'Radarr' : 'Sonarr';
      const localManager = mode(l) === 'Native' && l.ownerDefined;
      const canEdit = l.canConfigure && MQ.permits('settings');
      const managerReady = connected && assigned(l,services) && row?.manager === l.manager && !changed;
      const destination = connected ? (!l.ownerDefined && l.roots?.length ? l.roots.join(' · ') : managerReady ? 'See ' + type + ' folders' : 'Unavailable') :
        mode(l) === 'Native' ? l.roots?.join(' · ') || 'Unassigned' : 'No import destination';
      const processors = route?.processing;
      const processing = row?.processing?.state === 'disabled' ? 'Off · optional' : !MQ.permits('processing') ? 'Access required' :
        Array.isArray(processors) ? !processors.length ? 'Off · optional' :
          processors.some(x => x.processor?.state === 'observed' && x.nodes > 0) ? 'Worker observed · verify flow' : 'Check worker and nodes' : 'Status unavailable';
      body.innerHTML = String(html`<div class="lo-owner">
        <div><small>Managed by</small><h2>${who}</h2>
          <p>${localManager ? 'Singularr chooses releases, sends them to your download client and imports the files.' :
          connected ? type + ' chooses releases and imports files. Singularr tracks progress and shows which actions are allowed.' :
          'Choose who handles searches, downloads and imports.'}</p></div>
        <div class="lo-actions">
          ${MQ.librarySwitch.button(l,inventory)}
          ${localManager && l.ownerDefined && MQ.pathImpact?.enabled() ? html`<button type="button" class="mq-btn" data-move-monitoring="${l.id}">Move monitoring</button>` : ''}
          ${managerReady && MQ.caller?.kind==='owner' ? html`<button class="mq-btn mq-btn--primary" data-manager-folders-open="${l.id}">${type} folders</button>` : ''}
          ${canEdit ? html`<button class="mq-btn ${localManager ? 'mq-btn--primary' : ''}" data-configure-library="${l.id}">${localManager ? 'Edit library' : 'Edit assignment'}</button>` : ''}
        </div></div>
        <div class="lo-info">
        <div><small>${connected ? type + ' profile' : 'Quality profile'}</small>${l.profile ? connected ? profName(l.profile) : direct(profile(l),profName(l.profile)) : 'None assigned'}</div>
        <div><small>Playback</small>${l.plexKey ? 'Media server · ' + l.name : 'No media server linked'}</div>
        <div><small>${connected ? type + ' roots' : 'Import destination'}</small><code>${destination}</code></div></div>
        <div class="lo-next"><div><small>${next.label === 'Check library' ? 'Next step' : 'Needs attention'}</small>
          <h3>${next.task}</h3><p>${next.why}</p></div><a class="mq-btn" href="${next.href}">${next.label}</a></div>
        <div class="lo-info"><div><small>Subtitles</small>${mode(l) === 'Native' && l.ownerDefined ?
          direct(MQ.to('library',{workspace:'subtitles',library:l.id}),coverage(l,subtitles)) : 'Available with Singularr management'}</div>
        <div><small>Processing</small>${MQ.permits('processing') ? direct(MQ.to('processing',null,{tab:'setup'}),processing) : processing}</div>
        <div><small>Recent delivery</small>${delivery ? direct(delivery.href,delivery.title + ' · ' + delivery.state[0]) :
          connected ? direct(manager(l,services),'Check the manager') : MQ.delivery.enabled() ? missingHistory ? 'History unavailable' : 'No deliveries reported' : 'Owner access required'}</div></div>
        ${route?.native?.clients?.some(c => c.selected && c.completedRoot?.pathReported && c.completedRoot.visible == null) ?
          html`<small class="lo-note">The download client reports its path. Only the workspace can confirm its own access.</small>` : ''}
        <nav aria-label="Library shortcuts">${next.href !== check(l) && (!connected || (assigned(l,services) && l.managerLibrary)) ? direct(check(l),'Check library') : ''}
          ${next.href !== folders(l) ? direct(folders(l),'Check folder paths') : ''}${connected ? next.href !== manager(l,services) ? direct(manager(l,services),type + ' connection') : '' : mode(l)==='Native' ?
            [next.href !== sources(l) ? direct(sources(l),'Indexers') : '',next.href !== clients(l) ? direct(clients(l),'Download clients') : '',l.ownerDefined && MQ.caller?.kind === 'owner' ? direct(wanted(l),'Wanted') : ''] : ''}
          ${next.href !== edit(l) ? direct(edit(l),'Details') : ''}</nav>`);
    }
    pick.onchange = () => { location.hash = setup({id:pick.value}); };
    $('[data-overview-refresh]',host).onclick = draw;
    const follow = () => {
      if (!host.isConnected) { removeEventListener('mq:hash',follow); return; }
      if (MQ.hash.get('tab')==='libraries' && last !== MQ.hash.get('library')) draw();
    };
    addEventListener('mq:hash',follow);
    draw();
    return () => { request++; removeEventListener('mq:hash',follow); };
  };
})();
