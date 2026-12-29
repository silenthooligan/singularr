/* Read-only desktop route for one library. The saved order and Plex mapping come
   from the exact definition revision that the server used to rehearse its route. */
(() => {
  'use strict';
  const { $, html, fmt, icon } = MQ;
  const get = path => MQ.send('GET', path, undefined, AbortSignal.timeout(25000), {cache:'no-store'});
  const one = rows => rows.length === 1 ? rows[0] : null;
  const pathOf = folder => folder.relative ? folder.root.replace(/\/$/, '') + '/' + folder.relative : folder.root;
  const missing = {
    mountChanged:'Destination mount changed. Choose a folder on the current mount.',
    competingLibrary:'Overlaps another library. Choose separate destinations.',
    downloadOverlap:'Overlaps completed downloads. Choose a separate destination.',
    rootUnverified:'Mount visibility unverified. Recheck folders.',
    rootStale:'Storage check is stale. Recheck folders.',
    noRoom:'Insufficient space for this import. Free space or use another destination.',
    spaceUnknown:'Free space unknown. Check the destination before importing.',
  };
  function observed(sample) {
    if (!sample) return 'No storage check';
    if (sample.stale) return 'Stale observation';
    if (!sample.pathReported) return 'Path unavailable';
    return sample.visible === true ? 'Visible' : sample.visible === false ? 'Not visible' : 'Visibility unknown';
  }
  const path = (value, empty) => value ? html`<code>${value}</code>` : html`<span class="muted">${empty}</span>`;
  const hint = text => html`<p class="lr-warning">${text}</p>`;
  function mountHelp(name, variable, example, value) {
    const sample = variable + '=' + example;
    return html`<div><b>${name}</b>${path(value, 'No mount configured')}
      <small>${variable}</small><button type="button" class="mq-btn mq-btn--sm" data-copy="${sample}" data-copied="Example">Copy example</button>
      <code>${sample}</code></div>`;
  }
  function mounts(l, root, downloads, configured) {
    const movie = l.kind === 'movie';
    return html`<details class="lr-mounts" ${MQ.raw(!root || !configured ? 'open' : '')}><summary>Installation mounts</summary>
      <p>Set the container paths in your deployment environment and recreate the affected containers. Mount completed downloads and media read-only in the workspace. Give the separate placement service write access to media destinations. Pick subfolders inside that mount in the library editor.</p>
      <div class="lr-pair">${mountHelp('Completed downloads', 'SINGULARR_NATIVE_DOWNLOAD_ROOT', '/data/completed', downloads || (configured ? 'Configured · path unavailable' : ''))}
        ${mountHelp(movie ? 'Movies' : 'Shows', movie ? 'SINGULARR_NATIVE_MOVIE_ROOT' : 'SINGULARR_NATIVE_SHOW_ROOT', movie ? '/data/movies' : '/data/shows', root)}</div></details>`;
  }
  function destinations(d, native, library) {
    if (!d.destinations.length) return hint('No import destination. Open the library editor and choose a folder.');
    return d.destinations.map((folder, i) => {
      const check = one(native.destinations.filter(r => r.position === i + 1));
      const sample = check?.workspaceMount;
      const scan = library.link === 'matched' ? 'Whole-section scan' : 'No verified media server section';
      return html`<div class="lr-destination">
        <div><small>Priority ${i + 1} · ${d.kind === 'movie' ? 'Movie' : 'Series'} destination</small>
          ${path(pathOf(folder))}<span>Mount · ${observed(sample)}${!sample?.stale && sample?.availableBytes != null ? ' · ' + fmt.size(sample.availableBytes) + ' free' : ''}</span>
          ${!check ? hint('Destination check unavailable.') : check.storageBlock ? hint(missing[check.storageBlock] || 'Check this folder.') : ''}
          ${check?.overlapsDownloads && check.storageBlock !== 'downloadOverlap' ? hint(missing.downloadOverlap) : ''}
          ${check?.competingLibrary && check.storageBlock !== 'competingLibrary' ? hint(missing.competingLibrary) : ''}</div>
        <div><small>Server folder</small>${path(folder.plexFolder, scan)}
          ${!folder.plexFolder && library.link === 'matched' ? hint('Map a server folder to limit the scan.') : ''}
          <span>${library.observed ? 'Section ' + library.observed.section + ' · ' : ''}${library.discovery.state === 'ready' ? 'Section seen' : fmt.cap(library.discovery.state)}</span>
          <small>${library.discovery.next}</small></div></div>`;
    });
  }
  function renderRoute(l, d, report, rows, mount, name, required) {
    const { native, library } = report;
    const workspace = one(rows.filter(r => r.observer === 'Singularr' && r.purpose === 'downloads'));
    const root = one(rows.filter(r => r.observer === 'Singularr' && r.purpose === 'library' && r.path === mount));
    const selected = native.clients.filter(c => c.selected);
    const category = MQ.caller.kind === 'owner' ? native.category : null;
    const step = library.import;
    const reason = {
      destinationRequired:'Choose an import destination in Edit library.',
      sectionRequired:'Open Library details and link a media server section in Edit configuration.',
      sectionMissing:'Check the server listing and verify the media server section in Library details.',
      mountChanged:missing.mountChanged,
      downloadRootMissing:'Set the completed downloads mount in the deployment.',
      placementReadOnly:'Ask the owner to review the placement service permissions.',
      workerMissing:'Configure the separate placement service.',
      syncDisabled:'Review sync settings with the owner.',
      placementUnverified:'Write access is verified during placement.',
    }[step.reason] || step.next;
    const granted = native.placementGranted && native.workerConfigured && step.reason === 'placementUnverified';
    const worker = step.state === 'restricted' ? 'Permission required' : !native.workerConfigured ? 'Placement service missing' :
      granted ? 'Placement permitted' : step.reason === 'placementReadOnly' ? 'Placement access is read-only' : 'Import · ' + fmt.cap(step.state);
    return html`<div class="lr-route">
      <section><h3>1 · Completed downloads</h3>
        ${selected.length ? selected.map(c => {
          const client = one(rows.filter(r => r.observer === c.client.service && r.purpose === 'downloads'));
          return html`<div><b>${name(c.client.service)} · ${fmt.cap(c.protocol)}</b>${path(client?.path, 'Client path unavailable')}
            <small>${fmt.cap(c.client.state)} · ${observed(c.completedRoot)}</small>
            ${!c.adds ? hint('Client cannot accept downloads.') : !c.callerGranted || !c.serviceGranted ? hint('Download permission required.') : ''}</div>`;
        }) : hint(native.clients.length ? 'No eligible download client.' : 'Download client not configured.')}
        <span>Category · ${category || (native.categorySet ? 'Set by owner' : 'Client default for torrents. Required for Usenet.')}</span>
        <a class="mq-link" href="#tab=integrations&role=downloads">Download clients</a></section>
      <section><h3>2 · Workspace</h3>${path(workspace?.path, native.downloadRootConfigured ? 'Path unavailable' : 'Missing download mount')}
        <span>${observed(native.workspaceDownloads)}</span><small>Read-only access is expected. The client and workspace must see the same completed files.</small>
        ${!native.downloadRootConfigured ? hint('Set SINGULARR_NATIVE_DOWNLOAD_ROOT.') : ''}
        ${workspace?.writable === true || root?.writable === true ? hint('Review the workspace mounts. Use read-only access.') : ''}</section>
      <section><h3>3 · File placement</h3><b>${worker}</b><span>${reason}</span>
        ${granted ? html`<small>Check the import history to confirm delivery.</small>` : ''}
        <a class="mq-link" href="#tab=integrations&role=import">Import services</a></section></div>
      <section class="lr-targets"><h3>4 · Destination and media server</h3>
        ${required ? html`<small>Checking ${fmt.size(required)} plus 1 GiB for a new title folder</small>` : ''}
        ${destinations(d, native, library)}</section>
      ${mounts(l, mount, workspace?.path, native.downloadRootConfigured)}`;
  }

  MQ.libraryRoutes = (slot, ws) => {
    let ticket = 0, last;
    const name = id => ws.integrations?.find(i => i.id === id)?.name || id;
    const owner = MQ.caller.kind === 'owner';
    const required = () => {
      const bytes = Number(MQ.hash.get('requiredBytes'));
      return Number.isSafeInteger(bytes) && bytes > 0 ? bytes : null;
    };
    slot.innerHTML = String(html`<div class="lr" data-library-routes>
      <div class="lr-controls"><label class="mq-field">Library<select class="mq-input" data-route-library></select></label>
        <button type="button" class="mq-btn" data-route-recheck>${icon('refresh', 'mq-icon--sm')}Recheck folders</button>
        <a class="mq-link" href="#tab=libraries">All libraries</a></div>
      <p class="st-fine" role="status" aria-live="polite"></p><div class="lr-body"></div></div>`);
    const pick = $('[data-route-library]', slot), button = $('[data-route-recheck]', slot);
    const body = $('.lr-body', slot), status = $('[role=status]', slot);
    const show = async force => {
      const id = MQ.hash.get('library'), size = required();
      const key = JSON.stringify([id, size]);
      if (!force && key === last) return;
      last = key;
      const token = ++ticket;
      const alive = () => token === ticket && slot.isConnected;
      button.disabled = true;
      body.replaceChildren();
      status.textContent = 'Reading library settings…';
      const inventory = await get('/libraries');
      if (!alive()) return;
      const stop = message => { status.textContent = message; button.disabled = false; };
      if (!inventory.ok || !Array.isArray(inventory.data?.libraries)) {
        pick.replaceChildren();
        return stop(inventory.status === 403 ? 'Library access required.' : 'Libraries unavailable. Recheck folders.');
      }
      const data = inventory.data;
      const libs = data.libraries.filter(MQ.librarySetup.media);
      const l = id ? one(libs.filter(x => x.id === id)) : libs[0];
      pick.replaceChildren(...libs.map(x => {
        const same = libs.some(y => y.id !== x.id && y.name === x.name && y.kind === x.kind);
        return new Option(`${x.name} · ${x.kind === 'movie' ? 'Movies' : 'Shows'}${same ? ' · ' + x.id : ''}`, x.id);
      }));
      if (!l) {
        pick.value = '';
        if (!libs.length && data.canCreate) body.innerHTML = String(html`<a class="mq-btn" href="#tab=libraries&add=library">Add library</a>`);
        return stop(id ? 'Library unavailable. Select a current library.' : 'Add a movie or show library to map its folders.');
      }
      pick.value = l.id;
      const details = MQ.librarySetup.canGuide(l, data);
      const title = html`<div class="lr-header"><h2>${l.name}</h2><span>${MQ.librarySetup.owner(l, name)}</span>
        ${details ? html`<a class="mq-btn mq-btn--sm" href="#tab=libraries&native=${encodeURIComponent(l.id)}">${MQ.librarySetup.label(l)}</a>` : ''}
        <a class="mq-link" href="#tab=libraries&open=${encodeURIComponent(l.id)}">Library details</a></div>`;
      body.innerHTML = String(title);
      const root = one((data.mounts || []).filter(m => m.kind === l.kind && m.purpose === 'library'))?.paths?.[0];
      if (!l.ownerDefined || l.management !== 'native') {
        body.insertAdjacentHTML('beforeend', String(html`<div class="lr-pair">
          <div><b>Catalog folders</b>${l.locations?.length ? l.locations.map(p => path(p)) : 'None reported'}</div>
          <div><b>${l.ownerDefined ? 'Assigned folders' : 'Manager folders'}</b>${l.roots?.length ? l.roots.map(p => path(p)) : 'None reported'}</div></div>
          ${l.manager ? html`<a class="mq-link" href="#tab=integrations&open=${encodeURIComponent(l.manager)}">Manage ${name(l.manager)}</a>` : ''}`));
        return stop(l.manager ? 'The connected manager handles imports. Its folders stay in that service.' :
          details ? 'Use Singularr to choose an import destination.' : 'Ask the owner to set up a Singularr destination.');
      }
      if (!MQ.permits('acquire')) return stop('Ask the owner for Acquire access to view the file route.');
      status.textContent = 'Checking paths and current placement settings…';
      const route = '/libraries/' + encodeURIComponent(l.id);
      const query = size ? '?requiredBytes=' + size : '';
      const [definition, storage] = await Promise.all([get(route), owner ? get('/storage/preflight' + query) : null]);
      if (!alive()) return;
      const saved = definition.data;
      if (!definition.ok || saved?.id !== l.id || saved.archived || !Number.isSafeInteger(saved.revision) ||
          saved.definition?.kind !== l.kind || saved.definition.choices.mode !== 'native') {
        return stop(definition.status === 403 ? 'Library permission required.' : 'The library changed or is unavailable. Recheck folders.');
      }
      const response = await get(route + '/routes?revision=' + saved.revision + (size ? '&requiredBytes=' + size : ''));
      if (!alive()) return;
      const report = response.data;
      if (!response.ok || report?.library?.definitionId !== l.id || report.library.identity !== 'active' ||
          report.library.revision !== saved.revision || report.library.kind !== l.kind || report.library.mode !== 'native') {
        return stop(response.status === 403 ? 'Library, Settings and Acquire access required.' :
          response.status === 409 || response.ok ? 'Library evidence changed. Recheck folders.' : 'Route unavailable. Recheck folders.');
      }
      if (!report.native) return stop('Singularr could not identify one route. Check the media server section in Library details.');
      const binding = report.library.observed;
      if (report.library.link === 'matched' && (!binding?.source || !binding.machine || !binding.section ||
          binding.kind !== l.kind || MQ.librarySetup.key(binding) !== MQ.librarySetup.key(saved.definition.plexSource))) {
        return stop('The linked media server section changed. Recheck folders.');
      }
      const samples = storage?.ok && storage.data?.requiredBytes === size && Array.isArray(storage.data.rows) ? storage.data.rows : null;
      body.innerHTML = String(html`${title}${renderRoute(l, saved.definition, report, samples || [], root, name, size)}`);
      stop(!owner ? 'This view omits client paths and the category. Ask the owner to refresh storage observations.' :
        !samples ? 'Storage observations unavailable. Recheck folders.' : 'Read-only check. Paths are shown as each service sees them.');
    };
    const select = (force = false) => {
      const run = show(force);
      const current = ticket;
      run.catch(() => {
        if (slot.isConnected && ticket === current) {
          status.textContent = 'Route evidence unavailable. Recheck folders.';
          button.disabled = false;
        }
      });
    };
    button.onclick = () => select(true);
    pick.onchange = () => MQ.hash.set({library:pick.value});
    return {select, release:() => { ticket++; }};
  };
})();
